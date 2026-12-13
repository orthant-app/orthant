//! Structured stdout sink, flushed after each fact.
pub(crate) use orthant_core::log::Sink;
use orthant_core::log::format_line;
use std::io::Write;

/// Writes one line to stdout and flushes it, so a reader tailing the file
/// sees each fact when it happens.
pub fn line(event: &str, fields: &[(&str, String)]) {
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "{}", format_line(event, fields));
    let _ = stdout.flush();
}

/// The app's sink: [`line()`].
pub struct Stdout;

impl Sink for Stdout {
    fn line(&mut self, event: &str, fields: &[(&str, String)]) {
        line(event, fields);
    }
}
