//! Format structured log lines for the host.

use crate::geometry::WinRect;

/// Use a single spelling of zero for coordinates on the display axes.
pub fn format_rect(r: WinRect) -> String {
    let [x, y, w, h] = [r.x, r.y, r.width, r.height].map(|v| if v == 0.0 { 0.0 } else { v });
    format!("[{x},{y},{w},{h}]")
}

/// Formats one line without the trailing newline.
pub fn format_line(event: &str, fields: &[(&str, String)]) -> String {
    let mut out = format!("[orthant] {event}");
    for (key, value) in fields {
        out.push(' ');
        out.push_str(key);
        out.push('=');
        out.push_str(&quote(value));
    }
    out
}

/// A value with whitespace or a quote, or an empty one, is double-quoted with
/// `"`, `\` and line breaks escaped, so each fact stays one line that splits on
/// spaces.
fn quote(value: &str) -> String {
    let needs = value.is_empty() || value.chars().any(|c| c.is_whitespace() || c == '"');
    if !needs {
        return value.to_string();
    }
    let escaped = value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r");
    format!("\"{escaped}\"")
}

pub trait Sink {
    fn line(&mut self, event: &str, fields: &[(&str, String)]);
}

impl Sink for Vec<String> {
    fn line(&mut self, event: &str, fields: &[(&str, String)]) {
        self.push(format_line(event, fields));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_event_and_fields_in_order() {
        assert_eq!(
            format_line(
                "place: started",
                &[("flags", "none".into()), ("machine", "mac".into())]
            ),
            "[orthant] place: started flags=none machine=mac"
        );
        assert_eq!(format_line("tray: quit", &[]), "[orthant] tray: quit");
    }

    #[test]
    fn quotes_values_that_would_split() {
        assert_eq!(
            format_line(
                "tray: failed",
                &[("error", r#"no "status" bar"#.into()), ("x", String::new())]
            ),
            r#"[orthant] tray: failed error="no \"status\" bar" x="""#
        );
    }

    #[test]
    fn format_rect_normalizes_negative_zero() {
        assert_eq!(
            format_rect(WinRect::new(-0.0, 30.0, 960.0, 1050.0)),
            "[0,30,960,1050]"
        );
        assert_eq!(
            format_rect(WinRect::new(-0.5, -0.0, -0.0, -0.0)),
            "[-0.5,0,0,0]"
        );
    }
}
