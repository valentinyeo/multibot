use super::*;

pub fn compute_unified_diff_lines(old: &str, new: &str, context: usize) -> Vec<String> {
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    if old_lines == new_lines {
        return Vec::new();
    }

    let n = old_lines.len();
    let m = new_lines.len();

    // Guard quadratic DP blowup on very large edits.
    if n.saturating_mul(m) > 250_000 {
        let mut out = Vec::with_capacity(n + m);
        for l in old_lines {
            out.push(format!("-{l}"));
        }
        for l in new_lines {
            out.push(format!("+{l}"));
        }
        return out;
    }

    let cols = m + 1;
    let mut dp = vec![0u32; (n + 1) * cols];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i * cols + j] = if old_lines[i] == new_lines[j] {
                dp[(i + 1) * cols + (j + 1)] + 1
            } else {
                dp[(i + 1) * cols + j].max(dp[i * cols + (j + 1)])
            };
        }
    }

    #[derive(Clone, Copy)]
    enum Op<'a> {
        Keep(&'a str),
        Del(&'a str),
        Ins(&'a str),
    }

    let mut ops = Vec::with_capacity(n + m);
    let (mut i, mut j) = (0usize, 0usize);
    while i < n && j < m {
        if old_lines[i] == new_lines[j] {
            ops.push(Op::Keep(old_lines[i]));
            i += 1;
            j += 1;
        } else if dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)] {
            ops.push(Op::Del(old_lines[i]));
            i += 1;
        } else {
            ops.push(Op::Ins(new_lines[j]));
            j += 1;
        }
    }
    while i < n {
        ops.push(Op::Del(old_lines[i]));
        i += 1;
    }
    while j < m {
        ops.push(Op::Ins(new_lines[j]));
        j += 1;
    }

    let mut include = vec![false; ops.len()];
    for (idx, op) in ops.iter().enumerate() {
        if !matches!(op, Op::Keep(_)) {
            let start = idx.saturating_sub(context);
            let end = (idx + context + 1).min(ops.len());
            for flag in &mut include[start..end] {
                *flag = true;
            }
        }
    }

    let mut out = Vec::new();
    for (idx, op) in ops.into_iter().enumerate() {
        if !include[idx] {
            continue;
        }
        match op {
            Op::Keep(l) => out.push(format!(" {l}")),
            Op::Del(l) => out.push(format!("-{l}")),
            Op::Ins(l) => out.push(format!("+{l}")),
        }
    }
    out
}

pub fn build_diff_block(path: Option<String>, raw_lines: Vec<String>) -> Option<DiffBlock> {
    if raw_lines.is_empty() {
        return None;
    }
    let added = raw_lines.iter().filter(|l| l.starts_with('+')).count() as u32;
    let removed = raw_lines.iter().filter(|l| l.starts_with('-')).count() as u32;
    let truncated_lines = raw_lines.len().saturating_sub(MAX_DIFF_LINES) as u32;
    let lines = raw_lines
        .into_iter()
        .take(MAX_DIFF_LINES)
        .map(|l| strip_base64_in_str(&l))
        .collect();
    Some(DiffBlock {
        path,
        added,
        removed,
        lines,
        truncated_lines,
    })
}
