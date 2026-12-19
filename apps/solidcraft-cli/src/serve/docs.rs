//! `GET /api/docs`: the plugin guide (docs/writing-a-plugin.md) as a page, so anyone writing a
//! plugin can read it on the server they're writing it for. The Markdown is ours and simple, so a
//! small renderer does: headings, paragraphs, flat lists, fenced code, pipe tables, inline code and
//! links. Everything is escaped first; the page runs no script.

use super::http::Response;
use super::oauth::esc;

const GUIDE: &str = include_str!("../../../../docs/writing-a-plugin.md");

/// The guide's page.
pub fn page() -> Response {
    let html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\">\
         <meta name=\"color-scheme\" content=\"light dark\"><title>Writing a plugin · SolidCraft Server</title><style>{STYLE}</style></head>\
         <body><main>{}</main></body></html>",
        render(GUIDE)
    );
    Response::new(200, "text/html; charset=utf-8", html.into_bytes())
        .with("Cache-Control", "no-cache")
        .with("X-Frame-Options", "DENY")
        .with("Content-Security-Policy", "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'")
}

const STYLE: &str = "\
:root{--bg:#fbfbfa;--fg:#1d1f21;--muted:#5c6166;--line:#dcdfe3;--code:#f0f1f3;--link:#1f5fbf}\
@media (prefers-color-scheme:dark){:root{--bg:#17191c;--fg:#e4e6e8;--muted:#a0a6ad;--line:#33373c;--code:#23262a;--link:#7fb0ff}}\
body{margin:0;background:var(--bg);color:var(--fg);font:16px/1.6 system-ui,sans-serif}\
main{max-width:46rem;margin:0 auto;padding:2rem 1.25rem 4rem}\
h1,h2,h3,h4{line-height:1.25;margin:2rem 0 .75rem}h1{margin-top:0}h2{border-bottom:1px solid var(--line);padding-bottom:.3rem}\
a{color:var(--link)}code{font:.9em ui-monospace,monospace;background:var(--code);padding:.1em .3em;border-radius:4px}\
pre{background:var(--code);padding:.9rem 1rem;border-radius:6px;overflow-x:auto}pre code{padding:0;background:none}\
table{border-collapse:collapse;margin:1rem 0;display:block;overflow-x:auto}th,td{border:1px solid var(--line);padding:.35rem .6rem;text-align:left;vertical-align:top}\
th{background:var(--code)}li{margin:.25rem 0}";

/// A heading's anchor: lower case, letters and digits, words joined by dashes (GitHub's way).
fn slug(text: &str) -> String {
    let plain: String = text.chars().filter(|c| *c != '`').collect();
    plain
        .to_lowercase()
        .chars()
        .filter_map(|c| match c {
            c if c.is_alphanumeric() => Some(c),
            ' ' | '-' => Some('-'),
            _ => None,
        })
        .collect()
}

/// Inline Markdown: `code` and [links](url), the rest escaped.
fn inline(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while !rest.is_empty() {
        let tick = rest.find('`');
        let link = rest.find('[');
        match (tick, link) {
            (Some(i), _) if link.is_none_or(|l| i < l) => {
                let after = rest.get(i + 1..).unwrap_or("");
                match after.find('`') {
                    Some(j) => {
                        out += &esc(rest.get(..i).unwrap_or(""));
                        out += &format!("<code>{}</code>", esc(after.get(..j).unwrap_or("")));
                        rest = after.get(j + 1..).unwrap_or("");
                    }
                    None => {
                        out += &esc(rest);
                        rest = "";
                    }
                }
            }
            (_, Some(i)) => {
                let after = rest.get(i + 1..).unwrap_or("");
                let parts = after.find("](").and_then(|j| after.get(j + 2..)?.find(')').map(|k| (j, k)));
                match parts {
                    Some((j, k)) => {
                        let label = after.get(..j).unwrap_or("");
                        let url = after.get(j + 2..j + 2 + k).unwrap_or("");
                        out += &esc(rest.get(..i).unwrap_or(""));
                        // Only links within the server or to https pages.
                        let safe = url.starts_with('#') || url.starts_with('/') || url.starts_with("https://");
                        out += &if safe { format!("<a href=\"{}\">{}</a>", esc(url), inline(label)) } else { inline(label) };
                        rest = after.get(j + 3 + k..).unwrap_or("");
                    }
                    None => {
                        out += &esc(rest.get(..=i).unwrap_or(""));
                        rest = after;
                    }
                }
            }
            _ => {
                out += &esc(rest);
                rest = "";
            }
        }
    }
    out
}

fn cells(line: &str) -> Vec<&str> {
    line.trim().trim_matches('|').split('|').map(str::trim).collect()
}

/// The guide's Markdown as HTML.
pub fn render(md: &str) -> String {
    let lines: Vec<&str> = md.lines().collect();
    let mut out = String::new();
    let mut i = 0;
    let mut para: Vec<&str> = Vec::new();
    let flush = |para: &mut Vec<&str>, out: &mut String| {
        if !para.is_empty() {
            *out += &format!("<p>{}</p>\n", inline(&para.join(" ")));
            para.clear();
        }
    };
    while let Some(line) = lines.get(i) {
        let t = line.trim_start();
        if t.starts_with("```") {
            flush(&mut para, &mut out);
            let mut code = Vec::new();
            i += 1;
            while let Some(l) = lines.get(i).filter(|l| !l.trim_start().starts_with("```")) {
                code.push(*l);
                i += 1;
            }
            out += &format!("<pre><code>{}</code></pre>\n", esc(&code.join("\n")));
        } else if let Some(level) = (1..=4).find(|n| t.starts_with(&format!("{} ", "#".repeat(*n)))) {
            flush(&mut para, &mut out);
            let text = t.get(level + 1..).unwrap_or("").trim();
            out += &format!("<h{level} id=\"{}\">{}</h{level}>\n", esc(&slug(text)), inline(text));
        } else if t.starts_with('|') && lines.get(i + 1).is_some_and(|n| n.trim_start().starts_with("|") && n.contains("---")) {
            flush(&mut para, &mut out);
            out += "<table><thead><tr>";
            for c in cells(t) {
                out += &format!("<th>{}</th>", inline(c));
            }
            out += "</tr></thead><tbody>";
            i += 2;
            while let Some(row) = lines.get(i).filter(|l| l.trim_start().starts_with('|')) {
                out += "<tr>";
                for c in cells(row) {
                    out += &format!("<td>{}</td>", inline(c));
                }
                out += "</tr>";
                i += 1;
            }
            out += "</tbody></table>\n";
            continue;
        } else if t.starts_with("- ") || t.starts_with("* ") || ordered(t).is_some() {
            flush(&mut para, &mut out);
            let numbered = ordered(t).is_some();
            out += if numbered { "<ol>" } else { "<ul>" };
            let mut item: Option<String> = None;
            while let Some(l) = lines.get(i) {
                let lt = l.trim_start();
                let start = if numbered { ordered(lt) } else { lt.strip_prefix("- ").or_else(|| lt.strip_prefix("* ")) };
                if let Some(text) = start {
                    if let Some(done) = item.take() {
                        out += &format!("<li>{}</li>", inline(&done));
                    }
                    item = Some(text.to_string());
                } else if !lt.is_empty() && l.starts_with(' ') && item.is_some() {
                    // A continuation line of the item before.
                    if let Some(it) = item.as_mut() {
                        it.push(' ');
                        it.push_str(lt);
                    }
                } else {
                    break;
                }
                i += 1;
            }
            if let Some(done) = item {
                out += &format!("<li>{}</li>", inline(&done));
            }
            out += if numbered { "</ol>\n" } else { "</ul>\n" };
            continue;
        } else if t.is_empty() {
            flush(&mut para, &mut out);
        } else {
            para.push(t);
        }
        i += 1;
    }
    flush(&mut para, &mut out);
    out
}

/// The text of a numbered list item (`1. text`).
fn ordered(line: &str) -> Option<&str> {
    let (n, rest) = line.split_once(". ")?;
    (!n.is_empty() && n.len() <= 3 && n.bytes().all(|b| b.is_ascii_digit())).then_some(rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_what_the_guide_uses_and_escapes_the_rest() {
        let html = render(
            "# Writing a `plugin`\n\nSome text\nwrapped, see [Errors](#errors) and [x](javascript:void).\n\n- one\n  more\n- two <b>\n\n1. first\n2. second\n\n| A | B |\n| --- | --- |\n| `x` | y |\n\n```\n<script>\n```\n",
        );
        assert!(html.contains("<h1 id=\"writing-a-plugin\">Writing a <code>plugin</code></h1>"), "{html}");
        assert!(html.contains("<p>Some text wrapped, see <a href=\"#errors\">Errors</a> and x.</p>"), "{html}");
        assert!(html.contains("<ul><li>one more</li><li>two &lt;b&gt;</li></ul>"), "{html}");
        assert!(html.contains("<ol><li>first</li><li>second</li></ol>"), "{html}");
        assert!(html.contains("<tr><td><code>x</code></td><td>y</td></tr>"), "{html}");
        assert!(html.contains("<pre><code>&lt;script&gt;</code></pre>"), "{html}");
        assert!(!html.contains("<script>") && !html.contains("javascript:"));
    }

    #[test]
    fn the_guide_renders_every_heading_it_links_to() {
        let html = render(GUIDE);
        for anchor in GUIDE.split("](#").skip(1).filter_map(|s| s.split(')').next()) {
            assert!(html.contains(&format!("id=\"{anchor}\"")), "the guide links to #{anchor}, which no heading has");
        }
    }
}
