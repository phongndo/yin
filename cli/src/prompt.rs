//! The questions `yin install` asks a person at a terminal. Line by line on
//! stdin and stderr, never in raw mode: a release build aborts on panic, which
//! would leave a raw terminal behind. Anything not a terminal is never asked.

use std::io::{BufRead, IsTerminal, Write};

/// Whether someone is there to answer.
pub fn interactive() -> bool {
    std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
}

pub struct Choice {
    pub label: String,
    pub detail: String,
    pub on: bool,
}

/// What the person answered to one prompt line.
#[derive(Debug, PartialEq)]
enum Answer {
    Done,
    Quit,
    All,
    None,
    Toggle(Vec<usize>),
    Unclear,
}

fn read(line: &str, count: usize) -> Answer {
    let words: Vec<&str> = line.split(|c: char| c.is_whitespace() || c == ',').filter(|word| !word.is_empty()).collect();
    match words.as_slice() {
        [] | ["y" | "yes"] => Answer::Done,
        ["q" | "quit"] => Answer::Quit,
        ["a" | "all"] => Answer::All,
        ["n" | "none"] => Answer::None,
        words => {
            let numbers: Option<Vec<usize>> =
                words.iter().map(|word| word.parse::<usize>().ok().filter(|n| (1..=count).contains(n))).collect();
            numbers.map_or(Answer::Unclear, Answer::Toggle)
        }
    }
}

/// Lets the person turn choices on and off. None when they quit, or the
/// terminal went away before they finished.
pub fn pick(question: &str, choices: &mut [Choice]) -> Option<()> {
    let mut err = std::io::stderr().lock();
    let mut lines = std::io::stdin().lock();
    let width = choices.iter().map(|choice| choice.label.chars().count()).max().unwrap_or(0);
    let _ = writeln!(err, "{question}");
    loop {
        let _ = writeln!(err);
        for (at, choice) in choices.iter().enumerate() {
            let mark = if choice.on { "x" } else { " " };
            let _ = writeln!(err, "  {}  [{mark}] {:width$}   {}", at + 1, choice.label, choice.detail);
        }
        let _ = writeln!(err);
        let _ = write!(err, "Numbers to toggle, a for all, n for none, Enter to continue, q to quit: ");
        let _ = err.flush();
        let mut line = String::new();
        if lines.read_line(&mut line).ok()? == 0 {
            let _ = writeln!(err);
            return None;
        }
        match read(&line, choices.len()) {
            Answer::Done => return Some(()),
            Answer::Quit => return None,
            Answer::All => choices.iter_mut().for_each(|choice| choice.on = true),
            Answer::None => choices.iter_mut().for_each(|choice| choice.on = false),
            Answer::Toggle(numbers) => numbers.into_iter().for_each(|n| choices[n - 1].on = !choices[n - 1].on),
            Answer::Unclear => {
                let _ = writeln!(err, "Type numbers from 1 to {}, a, n, q, or just Enter.", choices.len());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_the_person_typed() {
        assert_eq!(read("\n", 3), Answer::Done);
        assert_eq!(read("y\n", 3), Answer::Done);
        assert_eq!(read(" q ", 3), Answer::Quit);
        assert_eq!(read("a", 3), Answer::All);
        assert_eq!(read("none", 3), Answer::None);
        assert_eq!(read("1 3", 3), Answer::Toggle(vec![1, 3]));
        assert_eq!(read("2,3", 3), Answer::Toggle(vec![2, 3]));
        assert_eq!(read("4", 3), Answer::Unclear);
        assert_eq!(read("0", 3), Answer::Unclear);
        assert_eq!(read("claude", 3), Answer::Unclear);
    }
}
