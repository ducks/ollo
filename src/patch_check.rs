//! Bounded structural inspection of a single new-file patch; no code execution.
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};

pub const TOOL: &str = "worker.patch_check";

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CheckArgs {
    pub action_id: String,
    pub target: String,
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
