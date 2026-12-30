use std::io::{BufRead, BufReader, IsTerminal, Read};
use std::process::{Command, Stdio};
use std::sync::{OnceLock, mpsc};
use std::thread;
use std::time::Duration;

const SHELL_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_OUTPUT_BYTES: u64 = 1024 * 1024;
const MARKER: &[u8] = b"video-editor-path";

/// The PATH of the person's login shell. macOS gives an app that Finder opened a short one, without
/// Homebrew or npm. None keeps the PATH of the app. Blocks: not for the UI thread.
pub fn login_path() -> Option<&'static str> {
    static LOGIN_PATH: OnceLock<Option<String>> = OnceLock::new();

    LOGIN_PATH
        .get_or_init(|| {
            // From a terminal the PATH is already right, and an interactive shell would take the
            // terminal from the app.
            if !cfg!(target_os = "macos") || std::io::stdin().is_terminal() {
                return None;
            }
            let path = ask_shell();
            if path.is_none() {
                tracing::warn!("cannot ask the login shell for its PATH");
            }
            path
        })
        .as_deref()
}

fn ask_shell() -> Option<String> {
    let shell = std::env::var_os("SHELL").unwrap_or_else(|| "/bin/zsh".into());
    // Interactive too: nvm and its like add their folders in the file that only such a shell reads.
    let script = "echo; echo video-editor-path; /usr/bin/printenv PATH";
    let mut child = Command::new(shell)
        .args(["-l", "-i", "-c", script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let output = BufReader::new(child.stdout.take()?.take(MAX_OUTPUT_BYTES));

    // Its own thread: a program that the profile leaves behind can hold the output open for good.
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let path = output
            .split(b'\n')
            .map_while(Result::ok)
            .skip_while(|line| line != MARKER)
            .nth(1);
        let _ = sender.send(path);
    });
    let path = receiver.recv_timeout(SHELL_TIMEOUT).ok().flatten();
    let _ = child.kill();
    let _ = child.wait();

    String::from_utf8(path?)
        .ok()
        .filter(|path| !path.is_empty())
}
