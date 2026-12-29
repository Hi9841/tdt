//! Spelling after decoding. Bundled terms never enter acoustic search.
use super::dictionary::parse;
use std::borrow::Cow;
const DEVELOPER_TERMS: &str = include_str!("../../assets/dictionary/developer-terms.txt");

#[derive(Default)]
pub(crate) struct Node {
    children: std::collections::HashMap<String, Node>,
    entry: Option<Entry>,
}

struct Entry {
    written: String,
    personal: bool,
}

fn separator(c: char) -> bool {
    !c.is_alphanumeric() && !matches!(c, '_' | '+' | '#' | '-')
}

fn words(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.split(separator)
        .filter(|s| !s.is_empty())
        .map(|word| (word.as_ptr() as usize - text.as_ptr() as usize, word))
}

impl Node {
    fn insert(&mut self, spoken: &str, written: &str, personal: bool) {
        let mut node = self;
        let lower = spoken.to_lowercase();
        let mut end = 0;
        for (start, word) in words(&lower) {
            // Never turn a fragment of a name like user@example.com into the full name.
            if !matches!(&lower[end..start], "" | " " | ".") {
                return;
            }
            node = node.children.entry(word.to_owned()).or_default();
            end = start + word.len();
        }
        if end > 0 && end == lower.len() && !written.is_empty() {
            node.entry = Some(Entry {
                written: written.into(),
                personal,
            });
        }
    }

    pub(crate) fn build(personal: &[String]) -> Self {
        let mut root = Self::default();
        let mut names = std::collections::HashMap::new();
        for term in parse(DEVELOPER_TERMS) {
            names.insert(term.to_lowercase(), term);
        }
        for term in personal {
            if !term.contains("=>") {
                names.insert(term.to_lowercase(), term.clone());
            }
        }
        for term in names.values() {
            root.insert(term, term, false);
        }
        for line in include_str!("../../assets/dictionary/aliases.txt").lines() {
            let Some((term, aliases)) = line.split_once('|') else {
                continue;
            };
            let written = &names[&term.to_lowercase()];
            for alias in aliases.split('|') {
                root.insert(alias, written, false);
            }
        }
        for line in personal {
            let (spoken, written) = line.split_once("=>").unwrap_or((line, line));
            root.insert(spoken.trim(), written.trim(), true);
        }
        root
    }
    pub fn format(&self, text: String) -> String {
        // Fold ASCII once, preserving byte offsets into the original string.
        // Non-ASCII case mapping can change length, so fold those words separately.
        let lower = text.to_ascii_lowercase();
        let mut tokens = Vec::with_capacity(text.len() / 4 + 1);
        for (start, word) in words(&lower) {
            let key = if word.is_ascii() {
                Cow::Borrowed(word)
            } else {
                Cow::Owned(text[start..start + word.len()].to_lowercase())
            };
            tokens.push((start, start + word.len(), key));
        }
        let mut output = String::new();
        let mut copied = 0;
        let mut i = 0;
        while i < tokens.len() {
            let start = tokens[i].0;
            let mut node = self;
            let mut best: Option<(usize, &Entry)> = None;
            if !text[..start].ends_with(['.', '/', '@', '\\']) {
                for j in i..tokens.len() {
                    let (pos, end, ref word) = tokens[j];
                    if j > i && !matches!(&text[tokens[j - 1].1..pos], " " | ".") {
                        break;
                    }
                    let Some(child) = node.children.get(word.as_ref()) else {
                        break;
                    };
                    node = child;
                    let Some(entry) = &node.entry else { continue };
                    if text[start..end].contains('.') && !entry.written.contains('.') {
                        continue;
                    }
                    let tail = &text[end..];
                    if tail.starts_with(['/', '@', '\\'])
                        || tail
                            .strip_prefix('.')
                            .is_some_and(|s| s.starts_with(char::is_alphanumeric))
                    {
                        continue;
                    }
                    if entry.personal
                        || (best.is_none_or(|(_, e)| !e.personal)
                            && allowed(&entry.written, &tokens, i, j, &text))
                    {
                        best = Some((j, entry));
                    }
                }
            }
            if let Some((last, entry)) = best {
                let end = tokens[last].1;
                if text[start..end] != entry.written {
                    output.push_str(&text[copied..start]);
                    output.push_str(&entry.written);
                    copied = end;
                }
                i = last + 1;
            } else {
                i += 1;
            }
        }
        if copied == 0 {
            return text;
        }
        output.push_str(&text[copied..]);
        output
    }
}

fn allowed(
    term: &str,
    tokens: &[(usize, usize, Cow<'_, str>)],
    i: usize,
    j: usize,
    text: &str,
) -> bool {
    let spoken = &tokens[i].2;
    let near = |hints: &[&str]| {
        (i.saturating_sub(5)..(j + 6).min(tokens.len())).any(|k| {
            if (i..=j).contains(&k) {
                return false;
            }
            let gap = if k < i {
                &text[tokens[k].1..tokens[i].0]
            } else {
                &text[tokens[j].1..tokens[k].0]
            };
            !gap.contains(['.', '?', '!']) && hints.contains(&tokens[k].2.as_ref())
        })
    };
    if term == "localhost" && i != j {
        return tokens.len() == 2
            || tokens
                .get(j + 1)
                .is_some_and(|t| t.2.parse::<u16>().is_ok())
            || near(&[
                "port", "http", "https", "server", "curl", "tcp", "browser", "bind", "ping", "url",
                "api",
            ]);
    }
    if spoken == "readies" || spoken == "red" {
        return near(&["cache", "database", "cluster", "server", "code"]);
    }
    if i != j
        && tokens.len() > j - i + 1
        && matches!(
            term,
            "OpenSearch"
                | "BigQuery"
                | "endpoint"
                | "changelog"
                | "Firebase"
                | "systemd"
                | "Datadog"
                | "Elasticsearch"
                | "FastAPI"
                | "MySQL"
                | "PowerShell"
                | "Xcode"
                | "Webpack"
                | "Memcached"
                | "Vitest"
                | "Bitbucket"
        )
    {
        return near(&[
            "code",
            "database",
            "query",
            "table",
            "index",
            "module",
            "api",
            "server",
            "file",
            "version",
            "command",
            "build",
            "compiler",
            "project",
            "script",
            "logs",
            "client",
            "service",
            "package",
            "install",
            "release",
            "repository",
            "repo",
            "branch",
            "push",
            "commit",
            "git",
            "config",
            "schema",
            "sql",
            "journal",
            "http",
            "request",
            "endpoint",
            "cache",
            "shell",
            "terminal",
            "run",
            "bundle",
            "framework",
            "test",
            "tests",
        ]);
    }
    if spoken == "engine" {
        return near(&["proxy", "server", "config", "docker", "compose", "code"]);
    }
    // Keep ordinary words untouched outside technical contexts.
    match term {
        "Go" => {
            near(&["golang", "compiler", "goroutine"])
                || (i > 0 && tokens[i - 1].2 == "use" && near(&["code"]))
                || tokens.get(j + 1).is_some_and(|t| {
                    matches!(
                        t.2.as_ref(),
                        "code"
                            | "module"
                            | "package"
                            | "language"
                            | "build"
                            | "fmt"
                            | "mod"
                            | "compiler"
                    )
                })
        }
        "Rust" | "Swift" | "React" | "Java" | "Python" | "Cargo" | "Bash" | "REST" | "Angular"
        | "Lambda" | "Spring Boot" | "Kafka" | "Apache" | "Docker" | "Helm" | "Vault"
        | "Consul" | "Prometheus" | "Sentry" | "Jenkins" | "Azure" | "Snowflake" | "Bun"
        | "Yarn" | "Vue" | "Svelte" | "Tailwind" | "Django" | "Flask" | "Claude" | "Slack"
        | "Confluence" | "Notion" | "Linear" | "Drizzle" | "Jest" | "Playwright" | "Cypress"
        | "Storybook" | "Prettier" | "pandas" | "Anthropic" | "Terraform" => near(&[
            "code",
            "build",
            "package",
            "install",
            "project",
            "component",
            "compiler",
            "module",
            "function",
            "server",
            "api",
            "app",
            "framework",
            "library",
            "script",
            "runtime",
            "clippy",
            "borrow",
            "checker",
            "container",
            "compose",
            "pipeline",
            "config",
            "pod",
            "deploy",
            "deployment",
            "database",
            "cloud",
            "logs",
            "sdk",
            "client",
            "css",
            "cli",
            "shell",
            "repo",
            "repository",
            "cluster",
            "test",
            "tests",
            "model",
            "token",
            "tokens",
            "prompt",
            "aws",
            "language",
            "dependencies",
            "plugin",
            "format",
            "formatter",
            "version",
            "cache",
            "query",
            "metrics",
            "consumers",
            "dashboard",
            "endpoint",
            "import",
            "staging",
            "production",
            "gateway",
            "pull",
            "branch",
        ]),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_terms_match() {
        let w = Node::build(&[]);
        let terms = parse(DEVELOPER_TERMS);
        assert_eq!(terms.len(), 130);
        for name in terms {
            assert_eq!(
                w.format(format!("Use {} in the code.", name.to_lowercase())),
                format!("Use {name} in the code.")
            );
        }
    }

    #[test]
    fn phrases_and_context() {
        let w = Node::build(&[]);
        for (spoken, written) in [
            (
                "Open local host:3000, git hub and node js.",
                "Open localhost:3000, GitHub and Node.js.",
            ),
            ("Local host.", "localhost."),
            ("cube er net ease and post gres", "Kubernetes and Postgres"),
            (
                "Use rust and react in the project.",
                "Use Rust and React in the project.",
            ),
            (
                "docker compose and swift package",
                "Docker Compose and Swift package",
            ),
            (
                "git hub, web socket, type script",
                "GitHub, WebSocket, TypeScript",
            ),
        ] {
            assert_eq!(w.format(spoken.into()), written);
        }
        let ordinary = "Our local host welcomed us. Go and react to the rust. A swift response. github_id. github.com app.json /github. My red is darker. Please go to the server. The end point was near.";
        assert_eq!(w.format(ordinary.into()), ordinary);
    }
}
