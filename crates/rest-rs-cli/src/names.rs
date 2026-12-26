//! The spellings of one name: `order_item`, `OrderItem`, `order-items`.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Name {
    /// `order_item`: the module and folder.
    pub snake: String,
    /// `OrderItem`: the types.
    pub pascal: String,
    /// `order-items`: the URL path.
    pub route: String,
    /// `order items`: for messages.
    pub words: String,
}

const KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub",
    "ref", "return", "self", "static", "struct", "super", "trait", "true", "type", "unsafe", "use",
    "where", "while", "abstract", "become", "box", "do", "final", "macro", "override", "priv",
    "try", "typeof", "unsized", "virtual", "yield", "test", "main", "lib", "config", "health",
];

impl Name {
    /// Accepts `order-item`, `order_item`, `OrderItem` and `orderItem`.
    pub fn parse(input: &str) -> Result<Self, String> {
        let mut words: Vec<String> = Vec::new();
        let mut start_word = true;
        for character in input.chars() {
            match character {
                '-' | '_' | ' ' => start_word = true,
                c if c.is_ascii_alphanumeric() => {
                    if start_word || (c.is_ascii_uppercase() && !words.is_empty()) {
                        words.push(String::new());
                    }
                    if words.is_empty() {
                        words.push(String::new());
                    }
                    words
                        .last_mut()
                        .expect("just pushed")
                        .push(c.to_ascii_lowercase());
                    start_word = false;
                }
                other => {
                    return Err(format!(
                        "`{input}` contains `{other}`; use letters, digits, `-` and `_`"
                    ))
                }
            }
        }
        words.retain(|word| !word.is_empty());
        if words.is_empty() {
            return Err("the name is empty".to_owned());
        }
        if words[0].starts_with(|c: char| c.is_ascii_digit()) {
            return Err(format!("`{input}` starts with a digit; a Rust name cannot"));
        }
        let snake = words.join("_");
        if KEYWORDS.contains(&snake.as_str()) {
            return Err(format!(
                "`{snake}` is reserved (a Rust keyword or a name the project already uses)"
            ));
        }
        let pascal = words
            .iter()
            .map(|word| {
                let mut characters = word.chars();
                let first = characters.next().expect("words are not empty");
                first.to_ascii_uppercase().to_string() + characters.as_str()
            })
            .collect();
        let mut route_words = words.clone();
        let last = route_words.pop().expect("words are not empty");
        route_words.push(plural(&last));
        Ok(Self {
            snake,
            pascal,
            route: route_words.join("-"),
            words: words.join(" "),
        })
    }
}

/// English plural, good enough for URL paths: the path is easy to edit.
fn plural(word: &str) -> String {
    let ends = |suffix: &str| word.ends_with(suffix);
    if ends("s") || ends("x") || ends("z") || ends("ch") || ends("sh") {
        format!("{word}es")
    } else if ends("y")
        && !["ay", "ey", "iy", "oy", "uy"]
            .iter()
            .any(|vowel| ends(vowel))
    {
        format!("{}ies", &word[..word.len() - 1])
    } else {
        format!("{word}s")
    }
}

#[cfg(test)]
mod tests {
    use super::Name;

    #[test]
    fn every_input_style_gives_the_same_spellings() {
        for input in [
            "order-item",
            "order_item",
            "OrderItem",
            "orderItem",
            "Order Item",
        ] {
            let name = Name::parse(input).unwrap();
            assert_eq!(
                (
                    name.snake.as_str(),
                    name.pascal.as_str(),
                    name.route.as_str()
                ),
                ("order_item", "OrderItem", "order-items"),
                "{input}"
            );
        }
    }

    #[test]
    fn plurals() {
        for (input, route) in [
            ("product", "products"),
            ("category", "categories"),
            ("tax", "taxes"),
            ("key", "keys"),
            ("status", "statuses"),
        ] {
            assert_eq!(Name::parse(input).unwrap().route, route);
        }
    }

    #[test]
    fn bad_names_are_refused_with_a_reason() {
        for input in ["", "---", "1st", "fn", "a/b", "config"] {
            assert!(Name::parse(input).is_err(), "{input}");
        }
    }
}
