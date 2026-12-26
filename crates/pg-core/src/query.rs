//! 以簡單查詢協定執行 SQL，逐列回報結果

use futures_util::StreamExt;
use pgmote_shared::ExecEvent;
use tokio::sync::mpsc::{Receiver, Sender};
use tokio_postgres::{Client, Error, SimpleQueryMessage, error::ErrorPosition, error::SqlState};

use crate::connect::{Canceller, Notice};

/// 結果上限
#[derive(Clone, Copy)]
pub struct Limits {
    pub rows: u64,
    pub cell_bytes: usize,
}

/// 執行結束的方式
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Finished,
    Failed,
    ConnectionLost,
}

/// 驅動的錯誤轉成串流的錯誤事件
pub fn error_event(error: &Error) -> ExecEvent {
    match error.as_db_error() {
        Some(db) => ExecEvent::Error {
            code: "pg_error".into(),
            sqlstate: Some(db.code().code().to_owned()),
            message: db.message().to_owned(),
            detail: db.detail().map(str::to_owned),
            hint: db.hint().map(str::to_owned),
            position: match db.position() {
                Some(ErrorPosition::Original(position)) => Some(*position),
                _ => None,
            },
        },
        None => ExecEvent::Error {
            code: "connection_lost".into(),
            sqlstate: None,
            message: error.to_string(),
            detail: None,
            hint: None,
            position: None,
        },
    }
}

fn cut(text: &str, limit: usize) -> Option<String> {
    if text.len() <= limit {
        return None;
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    Some(text[..end].to_owned())
}

/// 送出事件；接收端離開後改為取消語句，之後只讀完不再送
pub struct Sink<'a> {
    sender: &'a Sender<ExecEvent>,
    canceller: &'a Canceller,
    pub gone: bool,
}

impl<'a> Sink<'a> {
    pub fn new(sender: &'a Sender<ExecEvent>, canceller: &'a Canceller) -> Self {
        Self { sender, canceller, gone: false }
    }

    pub async fn send(&mut self, event: ExecEvent) {
        if self.gone {
            return;
        }
        if self.sender.send(event).await.is_err() {
            self.gone = true;
            let canceller = self.canceller.clone();
            tokio::spawn(async move {
                let _ = canceller.cancel().await;
            });
        }
    }
}

fn notice_event(notice: Notice) -> ExecEvent {
    ExecEvent::Notice { severity: notice.severity, message: notice.message }
}

/// 執行整段 SQL，逐列送出結果；通知與結果依伺服器送出的順序交錯
pub async fn run(
    client: &Client,
    sql: &str,
    limits: Limits,
    sink: &mut Sink<'_>,
    notices: &mut Receiver<Notice>,
) -> Outcome {
    let mut stream = match client.simple_query_raw(sql).await {
        Ok(stream) => Box::pin(stream),
        Err(error) => {
            sink.send(error_event(&error)).await;
            return if error.as_db_error().is_some() { Outcome::Failed } else { Outcome::ConnectionLost };
        }
    };

    let (mut shown, mut discarded) = (0u64, 0u64);
    loop {
        // 通知先於之後的結果進入通道，兩邊都有東西時先送通知
        let message = tokio::select! {
            biased;
            Some(notice) = notices.recv() => {
                sink.send(notice_event(notice)).await;
                continue;
            }
            message = stream.next() => message,
        };
        let Some(message) = message else { break };
        match message {
            Ok(SimpleQueryMessage::RowDescription(columns)) => {
                shown = 0;
                discarded = 0;
                sink.send(ExecEvent::Columns { names: columns.iter().map(|c| c.name().to_owned()).collect() }).await;
            }
            Ok(SimpleQueryMessage::Row(row)) => {
                if shown >= limits.rows {
                    discarded += 1;
                    continue;
                }
                shown += 1;
                let mut values = Vec::with_capacity(row.len());
                let mut cuts = Vec::new();
                for index in 0..row.len() {
                    let value = row.try_get(index).ok().flatten();
                    values.push(value.map(|text| match cut(text, limits.cell_bytes) {
                        Some(short) => {
                            cuts.push(index);
                            short
                        }
                        None => text.to_owned(),
                    }));
                }
                sink.send(ExecEvent::Row { v: values, cut: cuts }).await;
            }
            Ok(SimpleQueryMessage::CommandComplete(affected)) => {
                sink.send(ExecEvent::Done { affected, shown, discarded }).await;
                shown = 0;
                discarded = 0;
            }
            Ok(_) => {}
            Err(error) => {
                sink.send(error_event(&error)).await;
                return if error.as_db_error().is_some() { Outcome::Failed } else { Outcome::ConnectionLost };
            }
        }
    }
    while let Ok(notice) = notices.try_recv() {
        sink.send(notice_event(notice)).await;
    }
    Outcome::Finished
}

/// 一個查詢的前幾列
pub struct Table {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    /// 還有更多列沒有讀
    pub truncated: bool,
}

/// 在唯讀交易中執行一個語句，逾時 30 秒；只讀前幾列，呼叫端用完要關閉連線
pub async fn read_only(client: &Client, sql: &str, limits: Limits) -> Result<Table, Error> {
    client.batch_execute("BEGIN READ ONLY; SET LOCAL statement_timeout = '30s'").await?;
    // 準備語句只收一個語句，後面不能再接 COMMIT 之類的第二句
    client.prepare(sql).await?;
    let mut stream = Box::pin(client.simple_query_raw(sql).await?);
    let mut table = Table { columns: Vec::new(), rows: Vec::new(), truncated: false };
    while let Some(message) = stream.next().await {
        match message? {
            SimpleQueryMessage::RowDescription(columns) => {
                table.columns = columns.iter().map(|column| column.name().to_owned()).collect();
            }
            SimpleQueryMessage::Row(_) if table.rows.len() as u64 >= limits.rows => {
                table.truncated = true;
                break;
            }
            SimpleQueryMessage::Row(row) => {
                let value = |index| row.try_get(index).ok().flatten();
                let short = |text: &str| cut(text, limits.cell_bytes).map_or_else(|| text.to_owned(), |text| text + "…");
                table.rows.push((0..row.len()).map(|index| value(index).map(short)).collect());
            }
            _ => {}
        }
    }
    Ok(table)
}

/// 探測目前的交易狀態
pub async fn tx_state(client: &Client) -> Result<&'static str, Error> {
    match client.simple_query("SELECT now() <> statement_timestamp()").await {
        Ok(messages) => {
            let in_tx = messages.iter().any(|m| matches!(m, SimpleQueryMessage::Row(row) if row.get(0) == Some("t")));
            Ok(if in_tx { "in_tx" } else { "idle" })
        }
        Err(error) if error.code() == Some(&SqlState::IN_FAILED_SQL_TRANSACTION) => Ok("failed"),
        Err(error) => Err(error),
    }
}
