//! LDAP 用戶端：綁定、搜尋、StartTLS（RFC 4511）

use std::sync::Arc;

use rustls::pki_types::ServerName;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
};
use tokio_rustls::TlsConnector;

use super::ber::{self, Reader};
use crate::{config::login::Ldap, https};

const MAX_MESSAGE: usize = 4 * 1024 * 1024;
const START_TLS: &[u8] = b"1.3.6.1.4.1.1466.20037";

const BIND: u8 = 0x60;
const BIND_DONE: u8 = 0x61;
const UNBIND: u8 = 0x42;
const SEARCH: u8 = 0x63;
const SEARCH_ENTRY: u8 = 0x64;
const SEARCH_DONE: u8 = 0x65;
const SEARCH_REFERENCE: u8 = 0x73;
const EXTENDED: u8 = 0x77;
const EXTENDED_DONE: u8 = 0x78;

const SUCCESS: u32 = 0;
const SIZE_LIMIT: u32 = 4;
const INVALID_CREDENTIALS: u32 = 49;

trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

pub struct Entry {
    pub dn: String,
    attributes: Vec<(String, Vec<Vec<u8>>)>,
}

impl Entry {
    /// 屬性的值；名稱不分大小寫
    pub fn values(&self, name: &str) -> &[Vec<u8>] {
        self.attributes.iter().find(|(found, _)| found.eq_ignore_ascii_case(name)).map_or(&[], |(_, values)| values)
    }

    pub fn text(&self, name: &str) -> Option<String> {
        let value = self.values(name).first().and_then(|value| String::from_utf8(value.clone()).ok())?;
        Some(value).filter(|value| !value.trim().is_empty())
    }
}

pub struct Connection {
    stream: Box<dyn Stream>,
    sent: u16,
}

/// 一次操作的結果代碼與伺服器的說明
struct Outcome {
    code: u32,
    message: String,
}

impl Outcome {
    fn read(body: &[u8]) -> Option<Self> {
        let mut reader = Reader(body);
        let code = reader.number(ber::ENUMERATED)?;
        reader.octets()?;
        Some(Self { code, message: String::from_utf8_lossy(reader.octets()?).into_owned() })
    }

    fn refused(&self, action: &str) -> String {
        format!("{action}：代碼 {} {}", self.code, self.message).trim_end().to_owned()
    }
}

fn odd() -> String {
    "LDAP 伺服器的回應不是預期的格式".into()
}

impl Connection {
    pub async fn open(ldap: &Ldap) -> Result<Self, String> {
        let address = (ldap.host.as_str(), ldap.port);
        let tcp = TcpStream::connect(address).await.map_err(|e| format!("連不上 {}:{}：{e}", ldap.host, ldap.port))?;
        let mut connection = Self { stream: Box::new(tcp), sent: 0 };
        if ldap.start_tls {
            let body = ber::wrap(EXTENDED, &[ber::tlv(0x80, START_TLS)]);
            let outcome = Outcome::read(&connection.ask(body, EXTENDED_DONE).await?).ok_or_else(odd)?;
            if outcome.code != SUCCESS {
                return Err(outcome.refused("伺服器不接受 StartTLS"));
            }
        }
        if ldap.tls || ldap.start_tls {
            let config = https::tls_config(ldap.ca.as_deref())?;
            let name = ServerName::try_from(ldap.host.clone()).map_err(|_| "主機名稱不能用來驗證憑證")?;
            let secured = TlsConnector::from(Arc::new(config)).connect(name, connection.stream).await;
            connection.stream = Box::new(secured.map_err(|e| format!("TLS 連線失敗：{e}"))?);
        }
        Ok(connection)
    }

    async fn send(&mut self, operation: Vec<u8>) -> Result<(), String> {
        self.sent += 1;
        let message = ber::wrap(ber::SEQUENCE, &[ber::integer(self.sent), operation]);
        self.stream.write_all(&message).await.map_err(|e| format!("送不出去：{e}"))?;
        self.stream.flush().await.map_err(|e| format!("送不出去：{e}"))
    }

    /// 只讀這則訊息的長度，後面的內容留在連線上
    async fn receive(&mut self) -> Result<(u8, Vec<u8>), String> {
        let lost = |e: std::io::Error| format!("連線中斷：{e}");
        let mut head = [0; 2];
        self.stream.read_exact(&mut head).await.map_err(lost)?;
        let extra = if head[1] < 128 { 0 } else { usize::from(head[1] & 127) };
        if head[0] != ber::SEQUENCE || extra > 4 {
            return Err(odd());
        }
        let mut size = vec![0; extra + 1];
        size[0] = head[1];
        self.stream.read_exact(&mut size[1..]).await.map_err(lost)?;
        let (size, _) = ber::length(&size).filter(|(size, _)| *size <= MAX_MESSAGE).ok_or_else(odd)?;
        let mut body = vec![0; size];
        self.stream.read_exact(&mut body).await.map_err(lost)?;

        let mut reader = Reader(&body);
        let id = reader.integer().ok_or_else(odd)?;
        let (tag, content) = reader.next().ok_or_else(odd)?;
        if id != u32::from(self.sent) {
            // 編號 0 是伺服器主動通知要斷線
            let reason = Outcome::read(content).map(|outcome| outcome.message).unwrap_or_default();
            return Err(format!("LDAP 伺服器中斷了連線 {reason}").trim_end().to_owned());
        }
        Ok((tag, content.to_vec()))
    }

    async fn ask(&mut self, operation: Vec<u8>, expected: u8) -> Result<Vec<u8>, String> {
        self.send(operation).await?;
        let (tag, body) = self.receive().await?;
        if tag == expected { Ok(body) } else { Err(odd()) }
    }

    /// 帳號或密碼不對時回傳 false
    pub async fn bind(&mut self, dn: &str, password: &str) -> Result<bool, String> {
        let body = [ber::integer(3), ber::octets(dn.as_bytes()), ber::tlv(0x80, password.as_bytes())];
        let outcome = Outcome::read(&self.ask(ber::wrap(BIND, &body), BIND_DONE).await?).ok_or_else(odd)?;
        match outcome.code {
            SUCCESS => Ok(true),
            INVALID_CREDENTIALS => Ok(false),
            _ => Err(outcome.refused("登入 LDAP 失敗")),
        }
    }

    /// 搜尋整個子樹；筆數超過上限時回傳已經收到的
    pub async fn search(
        &mut self,
        base: &str,
        filter: Vec<u8>,
        attributes: &[&str],
        limit: u16,
    ) -> Result<Vec<Entry>, String> {
        let names = attributes.iter().map(|name| ber::octets(name.as_bytes())).collect::<Vec<_>>();
        let body = [
            ber::octets(base.as_bytes()),
            ber::number(ber::ENUMERATED, 2),
            ber::number(ber::ENUMERATED, 0),
            ber::integer(limit),
            ber::integer(10),
            ber::tlv(0x01, &[0]),
            filter,
            ber::wrap(ber::SEQUENCE, &names),
        ];
        self.send(ber::wrap(SEARCH, &body)).await?;
        let mut entries = Vec::new();
        loop {
            let (tag, body) = self.receive().await?;
            match tag {
                SEARCH_ENTRY if entries.len() < usize::from(limit) => entries.push(entry(&body).ok_or_else(odd)?),
                SEARCH_REFERENCE => {}
                SEARCH_DONE => {
                    let outcome = Outcome::read(&body).ok_or_else(odd)?;
                    return match outcome.code {
                        SUCCESS | SIZE_LIMIT => Ok(entries),
                        _ => Err(outcome.refused("LDAP 搜尋失敗")),
                    };
                }
                _ => return Err(odd()),
            }
        }
    }

    pub async fn close(mut self) {
        let _ = self.send(ber::tlv(UNBIND, &[])).await;
        let _ = self.stream.shutdown().await;
    }
}

fn entry(body: &[u8]) -> Option<Entry> {
    let mut reader = Reader(body);
    let dn = String::from_utf8(reader.octets()?.to_vec()).ok()?;
    let mut list = Reader(reader.expect(ber::SEQUENCE)?);
    let mut attributes = Vec::new();
    while !list.0.is_empty() {
        let mut attribute = Reader(list.expect(ber::SEQUENCE)?);
        let name = String::from_utf8(attribute.octets()?.to_vec()).ok()?;
        let mut set = Reader(attribute.expect(0x31)?);
        let mut values = Vec::new();
        while !set.0.is_empty() {
            values.push(set.octets()?.to_vec());
        }
        attributes.push((name, values));
    }
    Some(Entry { dn, attributes })
}
