//! `php/run.php` as a process that is asked one scenario at a time.

use std::io::{BufRead as _, BufReader, Write as _};
use std::process::{ChildStdin, ChildStdout, Command, Stdio};

use serde_json::Value;

use crate::Failure;

/// It ends when its input is closed: when this is dropped.
pub struct Php {
    to: ChildStdin,
    from: BufReader<ChildStdout>,
}

impl Php {
    /// `command` runs `php/run.php` with `--package`.
    pub fn start(command: &str, database: &str) -> Result<Self, Failure> {
        let mut child = Command::new("sh")
            .args(["-c", &format!("exec {command} --database={database}")])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let (to, from) = (child.stdin.take().ok_or("no input")?, child.stdout.take().ok_or("no output")?);
        Ok(Self { to, from: BufReader::new(from) })
    }

    pub fn ask(&mut self, scenario: &Value) -> Result<Value, Failure> {
        writeln!(self.to, "{scenario}")?;
        self.to.flush()?;
        let mut line = String::new();
        self.from.read_line(&mut line)?;
        Ok(serde_json::from_str(&line)?)
    }
}
