//! Removes personal details from bug reports before they leave the machine.

use std::path::Path;

pub struct Redactor {
    /// Replaced anywhere they appear, longest first so nested paths go before their parents.
    paths: Vec<(String, &'static str)>,
    /// Replaced only as whole words, so short names do not mangle other text.
    words: Vec<(String, &'static str)>,
}

impl Redactor {
    pub fn new(
        home: &Path,
        username: Option<&str>,
        worktrees: &[&Path],
        packages: &[String],
        apk_names: &[String],
    ) -> Self {
        let mut paths: Vec<(String, &'static str)> = worktrees
            .iter()
            .map(|dir| (dir.to_string_lossy().into_owned(), "<worktree>"))
            .collect();
        let home = home.to_string_lossy().into_owned();
        if home.len() > 1 {
            paths.push((home, "~"));
        }
        for apk in apk_names.iter().filter(|apk| !apk.is_empty()) {
            paths.push((apk.clone(), "<apk>"));
        }
        paths.sort_by_key(|(text, _)| std::cmp::Reverse(text.len()));

        let mut words: Vec<(String, &'static str)> = packages
            .iter()
            .filter(|package| !package.is_empty())
            .map(|package| (package.clone(), "<package>"))
            .collect();
        if let Some(name) = username.filter(|name| name.len() >= 2) {
            words.push((name.to_string(), "<user>"));
        }
        words.sort_by_key(|(text, _)| std::cmp::Reverse(text.len()));
        Self { paths, words }
    }

    pub fn apply(&self, text: &str) -> String {
        let mut text = redact_keys(text);
        for (from, to) in &self.paths {
            text = replace_bounded(&text, from, to, false);
        }
        for (from, to) in &self.words {
            text = replace_bounded(&text, from, to, true);
        }
        text
    }
}

/// The emulator logs the host's adb key on boot; it identifies the machine.
const KEYED_SECRETS: [&str; 1] = ["adb.pubkey="];

fn redact_keys(text: &str) -> String {
    text.lines()
        .map(|line| {
            KEYED_SECRETS
                .iter()
                .fold(line.to_string(), |line, key| match line.find(key) {
                    Some(at) => format!("{}{key}<redacted>", &line[..at]),
                    None => line,
                })
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn continues_name(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-'
}

/// Replaces `from` where the text after it does not continue the name, so `/Users/jo` is not
/// found inside `/Users/jody`. With `whole_word` the text before must not continue it either.
fn replace_bounded(text: &str, from: &str, to: &str, whole_word: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(from) {
        let before = rest[..at].chars().next_back();
        let after = rest[at + from.len()..].chars().next();
        out.push_str(&rest[..at]);
        // A '-' before is a separator (android-<user>); a '.' joins a dotted name (x.com.app).
        let joined_before =
            whole_word && before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.');
        if joined_before || after.is_some_and(continues_name) {
            out.push_str(from);
        } else {
            out.push_str(to);
        }
        rest = &rest[at + from.len()..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn redactor() -> Redactor {
        Redactor::new(
            Path::new("/Users/jo"),
            Some("jo"),
            &[Path::new("/Users/jo/code/secret-app-wt")],
            &["com.secret.app".to_string()],
            &["secret-build.apk".to_string()],
        )
    }

    #[test]
    fn redacts_paths_names_and_packages() {
        let text = "up failed in /Users/jo/code/secret-app-wt (log /Users/jo/.droidtree/logs/x.log) \
                    for user jo, /private/tmp/android-jo; installed com.secret.app from ~/apks/secret-build.apk";
        let out = redactor().apply(text);
        assert_eq!(
            out,
            "up failed in <worktree> (log ~/.droidtree/logs/x.log) for user <user>, /private/tmp/android-<user>; \
             installed <package> from ~/apks/<apk>"
        );
    }

    #[test]
    fn drops_the_adb_key() {
        let out =
            redactor().apply("INFO |   androidboot.qemu.adb.pubkey=QAAAALFG= jo@unknown\nnext");
        assert_eq!(out, "INFO |   androidboot.qemu.adb.pubkey=<redacted>\nnext");
    }

    #[test]
    fn leaves_longer_words_alone() {
        let out = redactor().apply("jobs joined com.secret.application /Users/jody/x");
        assert_eq!(out, "jobs joined com.secret.application /Users/jody/x");
    }
}
