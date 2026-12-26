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
    "as",
    "async",
    "await",
    "break",
    "const",
    "continue",
    "crate",
    "dyn",
    "else",
    "enum",
    "extern",
    "false",
    "fn",
    "for",
    "if",
    "impl",
    "in",
    "let",
    "loop",
    "match",
    "mod",
    "move",
    "mut",
    "pub",
    "ref",
    "return",
    "self",
    "static",
    "struct",
    "super",
    "trait",
    "true",
    "type",
    "unsafe",
    "use",
    "where",
    "while",
    "abstract",
    "become",
    "box",
    "do",
    "final",
    "macro",
    "override",
    "priv",
    "try",
    "typeof",
    "unsized",
    "virtual",
    "yield",
    "test",
    "main",
    "lib",
    "config",
    "health",
    // `tests/api.rs` is the starter test of every project.
    "api",
    // Types the generated code uses: a resource with one of these names
    // would shadow them.
    "result",
    "error",
    "request",
    "response",
    "json",
    "string",
    "option",
    "vec",
    "arc",
    "some",
    "none",
    "ok",
    "err",
    "module",
    "controller",
    "application",
    "app",
    "schema",
    "validate",
    "status_code",
    "method",
    "router",
    "server",
    "guard",
    "interceptor",
    "next",
    "bytes",
    "query",
    "mutex",
    "hash_map",
    "serialize",
    "deserialize",
    // Crates a project depends on.
    "rest_rs",
    "std",
    "core",
    "alloc",
    "serde",
    "serde_json",
    "tokio",
    "tracing",
    "tracing_subscriber",
];

impl Name {
    /// Accepts `order-item`, `order_item`, `OrderItem` and `orderItem`.
    pub fn parse(input: &str) -> Result<Self, String> {
        let mut words: Vec<String> = Vec::new();
        let mut start_word = true;
        let characters: Vec<char> = input.chars().collect();
        for (index, &character) in characters.iter().enumerate() {
            match character {
                '-' | '_' | ' ' => start_word = true,
                c if c.is_ascii_alphanumeric() => {
                    // A capital starts a word after a lowercase letter or
                    // digit (`orderItem`), and at the end of an acronym
                    // (`APIKey` is `api` + `key`, not five words).
                    let previous = index.checked_sub(1).map(|i| characters[i]);
                    let next = characters.get(index + 1);
                    let boundary = c.is_ascii_uppercase()
                        && previous.is_some_and(|p| {
                            p.is_ascii_lowercase()
                                || p.is_ascii_digit()
                                || (p.is_ascii_uppercase()
                                    && next.is_some_and(|n| n.is_ascii_lowercase()))
                        });
                    if start_word || boundary {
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
        // Names that would shadow types the generated code uses, or the
        // starter test file.
        for input in [
            "result",
            "Error",
            "request",
            "api",
            "rest-rs",
            "status-code",
        ] {
            assert!(Name::parse(input).is_err(), "{input}");
        }
    }

    #[test]
    fn acronyms_stay_together() {
        for (input, snake, route) in [
            ("APIKey", "api_key", "api-keys"),
            ("HTTPServerLog", "http_server_log", "http-server-logs"),
            ("userID", "user_id", "user-ids"),
            ("OAuth2Client", "o_auth2_client", "o-auth2-clients"),
        ] {
            let name = Name::parse(input).unwrap();
            assert_eq!((name.snake.as_str(), name.route.as_str()), (snake, route));
        }
    }
}
