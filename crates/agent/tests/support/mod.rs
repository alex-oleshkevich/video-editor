#![allow(dead_code, clippy::unwrap_used)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use editor_agent::{ApiKey, Charge, Client, Ledger, LedgerError, Limits, Work};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use ulid::Ulid;

pub const KEY: &str = "sk-or-test";
pub const DOLLAR: i64 = 1_000_000;

/// A folder of one test, removed with it.
pub struct Folder(pub PathBuf);

impl Folder {
    pub fn new() -> Self {
        let path = std::env::temp_dir().join(format!("editor-agent-{}", Ulid::generate()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn ledger(&self) -> Ledger {
        Ledger::open(&self.0.join("budget.db")).unwrap()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn limits(task: i64) -> Limits {
    Limits {
        task: Some(task),
        project: None,
        month: None,
        confirm_above: None,
    }
}

pub fn charge(model: &str, estimate_micro_dollars: i64) -> Charge {
    Charge {
        task_id: "task".into(),
        project_id: "project".into(),
        work: Work::Image,
        model: model.into(),
        estimate_micro_dollars,
    }
}

#[derive(Clone, Debug)]
pub struct Request {
    pub line: String,
    pub authorization: Option<String>,
    pub body: Value,
}

pub enum Answer {
    Json(String),
    Events(Vec<Value>),
    /// Events, then a line that cannot be read, in place of the end.
    Broken(Vec<Value>),
    Bytes(Vec<u8>),
    /// A file with the id under which its price is asked.
    Speech(Vec<u8>),
    Never,
    Status(u16),
    Refusal(u16, Value),
    /// A file that comes in two halves, a moment apart.
    Halves(Vec<u8>),
    /// A stream of keep-alive lines that never brings data.
    KeepAlive,
}

pub struct Server {
    /// `http://127.0.0.1:port/`
    pub base: String,
    requests: Arc<Mutex<Vec<Request>>>,
}

impl Server {
    /// Runs on a thread of its own until the test process ends.
    pub fn start(answer: impl Fn(&Request, &str) -> Answer + Send + Sync + 'static) -> Self {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        let answer = Arc::new(answer);
        let (address, started) = mpsc::channel();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async move {
                let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
                let base = format!("http://{}/", listener.local_addr().unwrap());
                address.send(base.clone()).unwrap();
                while let Ok((stream, _)) = listener.accept().await {
                    tokio::spawn(serve(stream, base.clone(), seen.clone(), answer.clone()));
                }
            });
        });

        Self {
            base: started.recv().unwrap(),
            requests,
        }
    }

    pub fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }

    pub fn client(&self) -> Client {
        self.client_waiting(Duration::from_millis(500))
    }

    // For a test where a timeout is not the point: a loaded machine can take longer to answer.
    pub fn client_waiting(&self, timeout: Duration) -> Client {
        Client::with_local_server(ApiKey::new(KEY), &self.base, timeout).unwrap()
    }
}

async fn serve(
    mut stream: TcpStream,
    base: String,
    requests: Arc<Mutex<Vec<Request>>>,
    answer: Arc<impl Fn(&Request, &str) -> Answer>,
) {
    let mut received = Vec::new();
    let mut piece = [0; 4096];
    let request = loop {
        let length = stream.read(&mut piece).await.unwrap_or(0);
        if length == 0 {
            return;
        }
        received.extend_from_slice(&piece[..length]);
        if let Some(request) = parse(&received) {
            break request;
        }
    };
    requests.lock().unwrap().push(request.clone());

    let mut status = 200;
    let mut is_slow = false;
    let mut header = "";
    let (kind, body) = match answer(&request, &base) {
        Answer::Json(text) => ("application/json", text.into_bytes()),
        Answer::Events(events) => {
            let mut text: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
            text.push_str("data: [DONE]\n\n");
            ("text/event-stream", text.into_bytes())
        }
        Answer::Broken(events) => {
            let mut text: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
            text.push_str("data: {broken\n\n");
            ("text/event-stream", text.into_bytes())
        }
        Answer::Bytes(bytes) => ("application/octet-stream", bytes),
        Answer::Speech(bytes) => {
            header = "x-generation-id: gen-speech\r\n";
            ("audio/mpeg", bytes)
        }
        Answer::Never => return std::future::pending().await,
        Answer::KeepAlive => {
            let head = "HTTP/1.1 200 X\r\nconnection: close\r\n\r\n";
            let mut line = head.as_bytes();
            while stream.write_all(line).await.is_ok() {
                line = b": OPENROUTER PROCESSING\n\n";
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            return;
        }
        Answer::Status(code) => {
            status = code;
            ("application/json", Vec::new())
        }
        Answer::Refusal(code, body) => {
            status = code;
            ("application/json", body.to_string().into_bytes())
        }
        Answer::Halves(bytes) => {
            is_slow = true;
            ("application/octet-stream", bytes)
        }
    };
    let head = format!(
        "HTTP/1.1 {status} X\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n{header}\r\n",
        body.len()
    );
    // The client may stop reading a body that is too large.
    let _ = stream.write_all(head.as_bytes()).await;
    let (first, rest) = body.split_at(if is_slow { body.len() / 2 } else { 0 });
    let _ = stream.write_all(first).await;
    if is_slow {
        let _ = stream.flush().await;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let _ = stream.write_all(rest).await;
    let _ = stream.shutdown().await;
}

fn parse(received: &[u8]) -> Option<Request> {
    let end = received.windows(4).position(|four| four == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&received[..end]);
    let header = |name: &str| {
        head.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name)
                .then(|| value.trim().to_owned())
        })
    };
    let length: usize = header("content-length").map_or(0, |text| text.parse().unwrap());
    let body = received.get(end + 4..end + 4 + length)?;

    Some(Request {
        line: head.lines().next()?.to_owned(),
        authorization: header("authorization"),
        body: serde_json::from_slice(body).unwrap_or_default(),
    })
}

/// As the settings screen does it: over what is in the file now.
pub fn set_limits(ledger: &Ledger, limits: Limits) -> Result<(), LedgerError> {
    ledger.edit_limits_chosen_by_the_person(ledger.limits()?, limits)
}
