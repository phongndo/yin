//! `yin review --copy`: puts the feedback where the person can paste it into
//! any agent. A clipboard program where there is one; over SSH, tmux's buffer
//! or the terminal's own clipboard (OSC 52), which reaches the machine the
//! person sits at.

use std::io::{IsTerminal, Write};
use std::process::{Command, Stdio};

fn programs() -> Vec<Vec<&'static str>> {
    if cfg!(target_os = "macos") {
        return vec![vec!["pbcopy"]];
    }
    let mut list = Vec::new();
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        list.push(vec!["wl-copy"]);
    }
    if std::env::var_os("DISPLAY").is_some() {
        list.extend([vec!["xclip", "-selection", "clipboard"], vec!["xsel", "--clipboard", "--input"]]);
    }
    list
}

/// How long a clipboard program may take: one that hangs is given up on.
const LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

fn pipe(words: &[&str], text: &str) -> bool {
    let child =
        Command::new(words[0]).args(&words[1..]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    let Ok(mut child) = child else { return false };
    // Written beside the wait, so a program that reads none of it is still waited on for no longer.
    let writer = child.stdin.take().map(|mut stdin| {
        let text = text.to_owned();
        std::thread::spawn(move || stdin.write_all(text.as_bytes()).is_ok())
    });
    let ended = crate::finished_within(&mut child, LIMIT).is_some_and(|status| status.success());
    ended && writer.is_some_and(|writer| writer.join().unwrap_or(false))
}

fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (at, byte)| n | u32::from(*byte) << (16 - 8 * at));
        for at in 0..4 {
            out.push(if at <= chunk.len() { TABLE[(n >> (18 - 6 * at) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

/// Copies the text, and says where it went. Past a clipboard program, whether
/// it arrived is the terminal's to say, so that is what the answer says.
pub fn copy(text: &str) -> Result<&'static str, String> {
    let remote = std::env::var_os("SSH_CONNECTION").is_some();
    if !remote && programs().iter().any(|words| pipe(words, text)) {
        return Ok("the clipboard");
    }
    // tmux ignores a program's own OSC 52 by default, but passes its buffers on (tmux 3.2 and later).
    if std::env::var_os("TMUX").is_some() {
        return if pipe(&["tmux", "load-buffer", "-w", "-"], text) {
            Ok("a tmux buffer, and to your terminal's clipboard where tmux and the terminal allow it")
        } else {
            Err("tmux would not take it".into())
        };
    }
    let mut stderr = std::io::stderr();
    if stderr.is_terminal() {
        let sequence = format!("\x1b]52;c;{}\x07", base64(text.as_bytes()));
        if stderr.write_all(sequence.as_bytes()).and_then(|()| stderr.flush()).is_ok() {
            return Ok("your terminal's clipboard, if it accepts one from programs");
        }
    }
    Err("found no clipboard to copy to".into())
}

#[cfg(test)]
mod tests {
    use super::base64;

    #[test]
    fn encodes_base64() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }
}
