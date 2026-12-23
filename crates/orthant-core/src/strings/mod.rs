use crate::languages::Lang;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Strings {
    pub lang: Lang,
    pub app: &'static str,
}

impl Strings {
    fn render(self, texts: [&str; 4], arguments: &[(&str, &str)]) -> String {
        let mut output = String::new();
        self.render_into(texts[self.lang as usize], arguments, &mut output);
        output
    }

    fn render_into(self, mut text: &str, arguments: &[(&str, &str)], output: &mut String) {
        while let Some((literal, rest)) = text.split_once('{') {
            output.push_str(&literal.replace("Orthant", self.app));
            let (expression, remaining) = braced(rest);
            let mut fields = expression.splitn(3, ',').map(str::trim);
            let name = fields.next().unwrap();
            let value = arguments
                .iter()
                .find(|(key, _)| *key == name)
                .expect("message argument")
                .1;
            match fields.next() {
                None => output.push_str(value),
                Some(kind) => {
                    let selector = match kind {
                        "plural" => format!("={value}"),
                        "select" => value.to_owned(),
                        _ => panic!("unknown message expression {kind}"),
                    };
                    let form = select_form(fields.next().unwrap(), &selector);
                    self.render_into(form, arguments, output);
                }
            }
            text = remaining;
        }
        output.push_str(&text.replace("Orthant", self.app));
    }
}

// Split after the opening brace, respecting any braces within it.
fn braced(text: &str) -> (&str, &str) {
    let mut depth = 1;
    for (index, ch) in text.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return (&text[..index], &text[index + 1..]);
                }
            }
            _ => {}
        }
    }
    panic!("unclosed message expression")
}

fn select_form<'a>(mut forms: &'a str, selector: &str) -> &'a str {
    let mut other = None;
    while let Some((key, rest)) = forms.split_once('{') {
        let (form, remaining) = braced(rest);
        match key.trim() {
            key if key == selector => return form,
            "other" => other = Some(form),
            _ => {}
        }
        forms = remaining;
    }
    other.expect("message has an other form")
}

#[rustfmt::skip]
mod table;

#[cfg(any(test, feature = "test-support"))]
pub mod testing {
    pub fn english_left(text: &str, app: &str) -> Vec<String> {
        const ALLOWED: &[&str] = &[
            "Orthant",
            "macOS",
            "Windows",
            "Win",
            "Ctrl",
            "Alt",
            "Shift",
            "Enter",
            "Esc",
            "esc",
            "Return",
            "Space",
            "Tab",
            "Backspace",
            "Home",
            "End",
            "PgUp",
            "PgDn",
            "Del",
            "Num",
            "Lock",
            "pt",
            "px",
        ];
        let app_words: Vec<_> = app.split(|ch: char| !ch.is_ascii_alphabetic()).collect();
        text.split(|ch: char| !ch.is_ascii_alphabetic())
            .filter(|word| word.len() >= 2 && !ALLOWED.contains(word) && !app_words.contains(word))
            .map(str::to_owned)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::testing::english_left;

    #[test]
    fn chinese_and_key_legends_and_app_name_pass() {
        assert!(english_left("打开网格 Ctrl + Shift + Orthant 打开", "Orthant").is_empty());
        assert!(english_left("OrthantDev Ctrl+Enter U 6px", "OrthantDev").is_empty());
    }

    #[test]
    fn english_mixed_with_chinese_is_listed() {
        assert_eq!(english_left("Open 网格", "Orthant"), ["Open"]);
        assert_eq!(
            english_left(
                "Move left 向左 Double tap Enabled Close window Open Left Close",
                "Orthant"
            ),
            [
                "Close", "Double", "Enabled", "Left", "Move", "Open", "left", "tap", "window"
            ]
        );
        assert_eq!(
            english_left("Grid opened 网格已打开 Moved left Grid", "Orthant"),
            ["Grid", "Moved", "left", "opened"]
        );
    }

    #[test]
    fn a_named_app_word_is_allowed() {
        assert!(english_left("Open 网格", "Open").is_empty());
        assert!(english_left("Grid 打开", "Grid").is_empty());
    }
}
