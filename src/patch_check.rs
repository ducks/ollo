//! Bounded structural inspection of single-file patches; no code execution.
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};

pub const TOOL: &str = "worker.patch_check";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckKind {
    #[default]
    NewFile,
    Edit,
}

impl CheckKind {
    pub fn id(self) -> &'static str {
        match self {
            Self::NewFile => "single_new_file_patch.v1",
            Self::Edit => "single_file_edit_patch.v1",
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CheckArgs {
    pub action_id: String,
    pub target: String,
    #[serde(default)]
    pub kind: CheckKind,
}

pub fn validate_args(args: &serde_json::Value) -> Result<CheckArgs> {
    let input: CheckArgs = serde_json::from_value(args.clone())?;
    uuid::Uuid::parse_str(&input.action_id)?;
    validate_target(&input.target)?;
    Ok(input)
}

pub fn validate_target(target: &str) -> Result<()> {
    ensure!(
        !target.is_empty() && target.len() <= 512,
        "invalid target path"
    );
    ensure!(
        target.split('/').all(|part| !part.is_empty()
            && part != "."
            && part != ".."
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))),
        "invalid target path"
    );
    Ok(())
}

/// Return the number of added lines, or a fixed non-sensitive failure category.
pub fn inspect(proposal: &str, target: &str) -> std::result::Result<usize, &'static str> {
    if proposal.is_empty() || proposal.len() > 8192 || proposal.contains(['\0', '\r']) {
        return Err("invalid_size_or_newline");
    }
    let mut text = proposal.trim_end_matches('\n');
    if let Some(body) = text.strip_prefix("```diff\n") {
        text = body.strip_suffix("\n```").ok_or("invalid_envelope")?;
    }
    let mut lines = text.split('\n').peekable();
    let git_header = format!("diff --git a/{target} b/{target}");
    if lines.peek() == Some(&git_header.as_str()) {
        lines.next();
    }
    if lines.peek() == Some(&"new file mode 100644") {
        lines.next();
    }
    if lines.peek().is_some_and(|line| line.starts_with("index ")) {
        let line = lines.next().unwrap();
        let index = line.strip_prefix("index ").unwrap();
        let index = index.strip_suffix(" 100644").unwrap_or(index);
        let (old, new) = index.split_once("..").ok_or("invalid_metadata")?;
        if old.is_empty()
            || !old.bytes().all(|b| b == b'0')
            || !(4..=64).contains(&new.len())
            || !new
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("invalid_metadata");
        }
    }
    if lines.next() != Some("--- /dev/null")
        || lines.next() != Some(format!("+++ b/{target}").as_str())
    {
        return Err("wrong_file_headers");
    }
    let header = lines.next().ok_or("invalid_hunk")?;
    let range = header
        .strip_prefix("@@ -0,0 +1")
        .and_then(|v| v.strip_suffix(" @@"))
        .ok_or("invalid_hunk")?;
    let count = if range.is_empty() {
        1
    } else {
        range
            .strip_prefix(',')
            .and_then(|v| v.parse::<usize>().ok())
            .ok_or("invalid_hunk")?
    };
    if !(1..=400).contains(&count) {
        return Err("invalid_hunk");
    }
    let mut actual = 0;
    for line in lines {
        if !line.starts_with('+') {
            return Err("invalid_hunk_contents");
        }
        actual += 1;
    }
    if actual != count {
        return Err("line_count_mismatch");
    }
    Ok(count)
}

/// Inspect an existing-file edit without applying it or reading the target.
pub fn inspect_edit(proposal: &str, target: &str) -> std::result::Result<usize, &'static str> {
    if proposal.is_empty() || proposal.len() > 8192 || proposal.contains(['\0', '\r']) {
        return Err("invalid_size_or_newline");
    }
    let mut text = proposal.trim_end_matches('\n');
    if let Some(body) = text.strip_prefix("```diff\n") {
        text = body.strip_suffix("\n```").ok_or("invalid_envelope")?;
    }
    let mut lines = text.split('\n').peekable();
    let git_header = format!("diff --git a/{target} b/{target}");
    if lines.peek() == Some(&git_header.as_str()) {
        lines.next();
    }
    if lines.peek().is_some_and(|line| line.starts_with("index ")) {
        let index = lines.next().unwrap().strip_prefix("index ").unwrap();
        let index = index.strip_suffix(" 100644").unwrap_or(index);
        let (old, new) = index.split_once("..").ok_or("invalid_metadata")?;
        let valid = |v: &str| {
            (4..=64).contains(&v.len())
                && v.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        };
        if !valid(old) || !valid(new) {
            return Err("invalid_metadata");
        }
    }
    if lines.next() != Some(format!("--- a/{target}").as_str())
        || lines.next() != Some(format!("+++ b/{target}").as_str())
    {
        return Err("wrong_file_headers");
    }
    fn range(text: &str, prefix: char) -> Option<(usize, usize)> {
        let value = text.strip_prefix(prefix)?;
        let (start, count) = match value.split_once(',') {
            Some((a, b)) => (a.parse::<usize>().ok()?, b.parse::<usize>().ok()?),
            None => (value.parse::<usize>().ok()?, 1),
        };
        if start == 0 && count != 0 {
            return None;
        }
        Some((start, count))
    }
    let mut previous_old_end = 0usize;
    let mut previous_new_end = 0usize;
    let mut hunks = 0usize;
    let mut total_lines = 0usize;
    let mut additions = 0usize;
    let mut changes = 0usize;
    while let Some(header) = lines.next() {
        hunks += 1;
        if hunks > 16 {
            return Err("too_many_hunks");
        }
        let inner = header
            .strip_prefix("@@ ")
            .and_then(|v| v.split_once(" @@").map(|(h, _)| h))
            .ok_or("invalid_hunk")?;
        let mut fields = inner.split(' ');
        let (old_start, old_count) =
            range(fields.next().ok_or("invalid_hunk")?, '-').ok_or("invalid_hunk")?;
        let (new_start, new_count) =
            range(fields.next().ok_or("invalid_hunk")?, '+').ok_or("invalid_hunk")?;
        if fields.next().is_some() || old_start < previous_old_end || new_start < previous_new_end {
            return Err("invalid_hunk");
        }
        previous_old_end = old_start.checked_add(old_count).ok_or("invalid_hunk")?;
        previous_new_end = new_start.checked_add(new_count).ok_or("invalid_hunk")?;
        let (mut old_seen, mut new_seen) = (0usize, 0usize);
        while old_seen < old_count || new_seen < new_count {
            let line = lines.next().ok_or("line_count_mismatch")?;
            total_lines += 1;
            if total_lines > 400 {
                return Err("too_many_lines");
            }
            match line.as_bytes().first() {
                Some(b' ') => {
                    old_seen += 1;
                    new_seen += 1;
                }
                Some(b'-') => {
                    old_seen += 1;
                    changes += 1;
                }
                Some(b'+') => {
                    new_seen += 1;
                    additions += 1;
                    changes += 1;
                }
                _ => return Err("invalid_hunk_contents"),
            }
            if old_seen > old_count || new_seen > new_count {
                return Err("line_count_mismatch");
            }
        }
    }
    if hunks == 0 || changes == 0 {
        return Err("no_changes");
    }
    Ok(additions)
}
