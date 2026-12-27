//! 寄驗證碼的信：純文字內容與 SMTP 用戶端（RFC 5321）

use std::time::Duration;

use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    time::timeout,
};
use zeroize::Zeroizing;

use crate::{
    clock,
    config::smtp::{Security, Smtp},
    crypto,
    https::{self, Stream},
};

const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_LINE: u64 = 2048;
const MAX_LINES: usize = 64;

const SUBJECT: &str = "pgMote 驗證碼 / verification code";

#[derive(Clone, Copy)]
pub enum Purpose {
    Login,
    Setup,
}

fn letter(code: &str, purpose: Purpose) -> String {
    let (zh, en) = match purpose {
        Purpose::Login => (
            "如果不是你在登入，表示有人知道你的密碼，請立刻變更密碼。",
            "If you are not signing in right now, someone knows your password. Change it immediately.",
        ),
        Purpose::Setup => (
            "有人要用這個信箱接收 pgMote 的驗證碼。如果不是你，不用理會這封信。",
            "Someone is setting up this address to receive pgMote codes. If this was not you, ignore this message.",
        ),
    };
    format!(
        "你的 pgMote 驗證碼是 {code}，10 分鐘內有效。\r\n{zh}\r\n\r\n\
         Your pgMote verification code is {code}. It expires in 10 minutes.\r\n{en}\r\n"
    )
}

/// 只收單純的 ASCII 地址，不會混進換行或角括號
pub fn valid_address(text: &str) -> bool {
    let Some((local, domain)) = text.split_once('@') else { return false };
    let dotted = |part: &str, extra: &[u8]| {
        part.split('.').all(|label| {
            !label.is_empty() && label.bytes().all(|b| b.is_ascii_alphanumeric() || extra.contains(&b))
        })
    };
    text.len() <= 254
        && local.len() <= 64
        && dotted(local, b"!#$%&'*+-/=?^_`{|}~")
        && dotted(domain, b"-")
        && domain.split('.').all(|label| !label.starts_with('-') && !label.ends_with('-'))
}

struct Reply {
    code: u16,
    lines: Vec<String>,
}

struct Client {
    stream: BufReader<Box<dyn Stream>>,
}

impl Client {
    async fn read(&mut self) -> Result<Reply, String> {
        let odd = || "郵件伺服器的回應不是預期的格式".to_owned();
        let mut lines = Vec::new();
        loop {
            let mut line = Vec::new();
            let size = (&mut self.stream).take(MAX_LINE).read_until(b'\n', &mut line).await;
            if size.map_err(|e| format!("連線中斷：{e}"))? == 0 {
                return Err("郵件伺服器中斷了連線".into());
            }
            let line = String::from_utf8_lossy(&line).trim_end().to_owned();
            let code = line.get(..3).and_then(|code| code.parse::<u16>().ok()).ok_or_else(odd)?;
            let more = line.as_bytes().get(3) == Some(&b'-');
            lines.push(line.get(4..).unwrap_or_default().replace(char::is_control, " "));
            if !more {
                return Ok(Reply { code, lines });
            }
            if lines.len() == MAX_LINES {
                return Err(odd());
            }
        }
    }

    async fn expect(&mut self, code: u16, action: &str) -> Result<Reply, String> {
        let reply = self.read().await?;
        if reply.code == code { Ok(reply) } else { Err(format!("{action}：{} {}", reply.code, reply.lines.join(" "))) }
    }

    async fn write(&mut self, text: &str) -> Result<(), String> {
        let lost = |e: std::io::Error| format!("連線中斷：{e}");
        self.stream.write_all(text.as_bytes()).await.map_err(lost)?;
        self.stream.flush().await.map_err(lost)
    }

    async fn ask(&mut self, line: &str, code: u16, action: &str) -> Result<Reply, String> {
        self.write(&Zeroizing::new(format!("{line}\r\n"))).await?;
        self.expect(code, action).await
    }

    async fn sign_in(&mut self, hello: &Reply, username: &str, password: &str) -> Result<(), String> {
        const REFUSED: &str = "郵件伺服器不接受帳號或密碼";
        let offered = hello.lines.iter().map(|line| line.to_ascii_uppercase()).find(|line| line.starts_with("AUTH "));
        let offers = |name: &str| offered.as_ref().is_some_and(|line| line.split(' ').any(|word| word == name));
        if offers("PLAIN") {
            let token = Zeroizing::new(format!("\0{username}\0{password}"));
            let token = Zeroizing::new(crypto::b64(token.as_bytes()));
            self.ask(&Zeroizing::new(format!("AUTH PLAIN {}", *token)), 235, REFUSED).await?;
        } else if offers("LOGIN") {
            self.ask("AUTH LOGIN", 334, REFUSED).await?;
            self.ask(&crypto::b64(username.as_bytes()), 334, REFUSED).await?;
            self.ask(&Zeroizing::new(crypto::b64(password.as_bytes())), 235, REFUSED).await?;
        } else {
            return Err("郵件伺服器沒有提供 PLAIN 或 LOGIN 登入方式".into());
        }
        Ok(())
    }
}

fn message(from: &str, to: &str, body: &str) -> String {
    let domain = from.rsplit('@').next().unwrap_or_default();
    let id = crypto::b64url(&crypto::random_bytes::<16>());
    let encoded = crypto::b64(body.as_bytes());
    let lines = encoded.as_bytes().chunks(76).map(|line| String::from_utf8_lossy(line)).collect::<Vec<_>>();
    [
        &format!("Date: {}", clock::mail_date()),
        &format!("From: pgMote <{from}>"),
        &format!("To: <{to}>"),
        &format!("Subject: =?UTF-8?B?{}?=", crypto::b64(SUBJECT.as_bytes())),
        &format!("Message-ID: <{id}@{domain}>"),
        "MIME-Version: 1.0",
        "Auto-Submitted: auto-generated",
        "Content-Type: text/plain; charset=utf-8",
        "Content-Transfer-Encoding: base64",
        "",
        &lines.join("\r\n"),
        ".\r\n",
    ]
    .join("\r\n")
}

async fn deliver(smtp: &Smtp, to: &str, body: &str) -> Result<(), String> {
    let address = (smtp.host.as_str(), smtp.port);
    let tcp = TcpStream::connect(address).await.map_err(|e| format!("連不上 {}:{}：{e}", smtp.host, smtp.port))?;
    let own = tcp.local_addr().map_err(|e| format!("連線中斷：{e}"))?.ip();
    let hello = if own.is_ipv6() { format!("EHLO [IPv6:{own}]") } else { format!("EHLO [{own}]") };
    let ca = smtp.ca.as_deref();

    let mut stream: Box<dyn Stream> = Box::new(tcp);
    if smtp.security == Security::Tls {
        stream = https::secure(stream, &smtp.host, ca).await?;
    }
    let mut client = Client { stream: BufReader::new(stream) };
    client.expect(220, "郵件伺服器拒絕連線").await?;
    let mut offers = client.ask(&hello, 250, "郵件伺服器拒絕連線").await?;
    if smtp.security == Security::Starttls {
        client.ask("STARTTLS", 220, "郵件伺服器不接受 STARTTLS").await?;
        // 加密前多送來的內容可能是別人插進來的
        if !client.stream.buffer().is_empty() {
            return Err("郵件伺服器在加密前多送了內容".into());
        }
        client.stream = BufReader::new(https::secure(client.stream.into_inner(), &smtp.host, ca).await?);
        offers = client.ask(&hello, 250, "郵件伺服器拒絕連線").await?;
    }
    if let Some((username, password)) = &smtp.login {
        client.sign_in(&offers, username, password.expose()).await?;
    }
    client.ask(&format!("MAIL FROM:<{}>", smtp.from), 250, "郵件伺服器不接受寄件人").await?;
    client.ask(&format!("RCPT TO:<{to}>"), 250, "郵件伺服器不接受收件人").await?;
    client.ask("DATA", 354, "郵件伺服器不接受信件").await?;
    client.write(&message(&smtp.from, to, body)).await?;
    client.expect(250, "郵件伺服器不接受信件").await?;
    let _ = client.write("QUIT\r\n").await;
    Ok(())
}

pub async fn send_code(smtp: &Smtp, to: &str, code: &str, purpose: Purpose) -> Result<(), String> {
    let result = timeout(TIMEOUT, deliver(smtp, to, &letter(code, purpose))).await;
    result.unwrap_or_else(|_| Err(format!("郵件伺服器 {} 秒內沒有回應", TIMEOUT.as_secs())))
}
