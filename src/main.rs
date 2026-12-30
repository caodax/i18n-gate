//! Zero-dependency local linter that keeps Chinese inside dictionaries.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process;

const SKIP_DIRS: [&str; 6] = [
    ".git",
    "node_modules",
    "dist",
    "build",
    "target",
    ".undostack",
];
const DICT_TOKENS: [&str; 3] = ["LANGS", "I18N", "MESSAGES"];
#[cfg(test)]
const FIXED_FIELDS: [&str; 6] = ["file", "line", "rule", "snippet", "severity", "hint"];
const PINYIN_TOKENS: &[&str] = &[
    "xiangmu", "wenjian", "ceshi", "daima", "mulu", "zhongwen", "shiyong", "bangzhu",
    "anzhuang", "peizhi", "fanyi", "zidian", "jiance", "biaoti", "neirong", "wendang",
    "gongju", "shuju", "mima", "yonghu", "xinxi", "wangzhan", "yeqian", "lanmu", "tiaomu",
    "gonggao", "jiemian", "caidan", "anniu", "chuangkou", "gongneng", "wangluo", "fuwu",
    "chuli", "shuchu", "shuru", "baocuo", "tishi", "chenggong", "shibai", "kaishi", "jieshu",
    "baocun", "shanchu", "xiugai", "tianjia", "chaxun", "liebiao", "xiangqing", "shezhi",
    "quanxian", "denglu", "zhuce", "zhanghao", "mingcheng", "miaoshu", "biaoqian", "fenlei",
    "riqi", "shijian", "dizhi", "dianhua", "youxiang", "wenben", "tupian", "shipin",
];
const USAGE: &str = concat!(
    "Usage: i18n-gate [--json] [--fix-hint] [--glossary] [PATH]\n\n",
    "Options:\n",
    "  --json         Print findings as a JSON array with fixed fields.\n",
    "  --fix-hint     Append an actionable English fix instruction to each finding.\n",
    "  --glossary     Print the escaped glossary table only and exit 0.\n",
    "  -h, --help     Show this help message and exit 0.\n\n",
    "PATH is a file or directory to scan (default: current directory)."
);

#[derive(Clone, Debug, PartialEq, Eq)]
struct Finding {
    file: String,
    line: usize,
    rule: &'static str,
    snippet: String,
    severity: &'static str,
    hint: String,
    fix_hint: String,
}

#[derive(Debug, PartialEq, Eq)]
struct Opts {
    json: bool,
    fix_hint: bool,
    glossary: bool,
    help: bool,
    path: String,
}

fn is_han(ch: char) -> bool {
    matches!(ch as u32, 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF)
}

fn has_han(text: &str) -> bool {
    text.chars().any(is_han)
}

fn escape_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut units = [0u16; 2];
    for ch in text.chars() {
        if ch.is_ascii() {
            out.push(ch);
        } else {
            for unit in ch.encode_utf16(&mut units) {
                out.push_str(&format!("\\u{:04x}", unit));
            }
        }
    }
    out
}

fn json_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0];
    for (idx, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            starts.push(idx + 1);
        }
    }
    starts
}

fn line_at(starts: &[usize], offset: usize) -> usize {
    starts.partition_point(|&start| start <= offset)
}

fn trim_chars(text: &str, max: usize) -> String {
    text.trim().chars().take(max).collect()
}

fn make_finding(
    file: &str,
    line: usize,
    rule: &'static str,
    snippet: &str,
    severity: &'static str,
    hint: &str,
    fix_hint: &str,
) -> Finding {
    Finding {
        file: file.to_string(),
        line,
        rule,
        snippet: trim_chars(snippet, 240),
        severity,
        hint: escape_text(hint),
        fix_hint: escape_text(fix_hint),
    }
}

fn starts_with_at(bytes: &[u8], idx: usize, pat: &[u8]) -> bool {
    bytes.len() >= idx + pat.len() && &bytes[idx..idx + pat.len()] == pat
}

fn find_marker(bytes: &[u8], start: usize, pat: &[u8]) -> Option<usize> {
    if start + pat.len() > bytes.len() {
        return None;
    }
    (start..=bytes.len() - pat.len()).find(|&idx| &bytes[idx..idx + pat.len()] == pat)
}

fn skip_string(bytes: &[u8], mut idx: usize) -> usize {
    let quote = bytes[idx];
    idx += 1;
    while idx < bytes.len() {
        if bytes[idx] == b'\\' {
            idx += 2;
            continue;
        }
        if bytes[idx] == quote {
            return idx + 1;
        }
        idx += 1;
    }
    bytes.len()
}

fn skip_line_comment(bytes: &[u8], mut idx: usize) -> usize {
    while idx < bytes.len() && bytes[idx] != b'\n' {
        idx += 1;
    }
    idx
}

fn skip_block_comment(bytes: &[u8], idx: usize, closing: &[u8]) -> usize {
    match find_marker(bytes, idx + 2, closing) {
        Some(pos) => pos + closing.len(),
        None => bytes.len(),
    }
}

fn find_matching_brace(text: &str, open_idx: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut idx = open_idx;
    while idx < bytes.len() {
        match bytes[idx] {
            b'\'' | b'"' | b'`' => {
                idx = skip_string(bytes, idx);
                continue;
            }
            b'/' if starts_with_at(bytes, idx, b"//") => {
                idx = skip_line_comment(bytes, idx + 2);
                continue;
            }
            b'/' if starts_with_at(bytes, idx, b"/*") => {
                idx = skip_block_comment(bytes, idx, b"*/");
                continue;
            }
            b'{' => depth += 1,
            b'}' => {
                if depth == 0 {
                    return None;
                }
                depth -= 1;
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
        idx += 1;
    }
    None
}

fn comment_flags(ext: &str) -> Option<(bool, bool, bool, bool)> {
    match ext {
        ".py" => Some((true, false, false, false)),
        ".rs" | ".js" | ".ts" | ".jsx" | ".tsx" => Some((false, true, true, false)),
        ".html" => Some((false, true, true, true)),
        ".css" => Some((false, false, true, false)),
        ".vue" => Some((false, true, true, true)),
        _ => None,
    }
}

fn comment_hits(text: &str, ext: &str) -> Vec<(usize, String)> {
    let (allow_hash, allow_slash, allow_block, allow_html) = match comment_flags(ext) {
        Some(flags) => flags,
        None => return Vec::new(),
    };
    let bytes = text.as_bytes();
    let starts = line_starts(text);
    let mut hits: Vec<(usize, String)> = Vec::new();
    let mut seen: BTreeSet<(usize, String)> = BTreeSet::new();
    let mut idx = 0usize;
    let mut state = "code";
    let mut seg_start = 0usize;

    fn record(
        text: &str,
        starts: &[usize],
        begin: usize,
        end: usize,
        hits: &mut Vec<(usize, String)>,
        seen: &mut BTreeSet<(usize, String)>,
    ) {
        let seg = &text[begin..end];
        let mut cursor = begin;
        for raw_line in seg.split_inclusive('\n') {
            let trimmed = raw_line.trim();
            if !trimmed.is_empty() && has_han(trimmed) {
                let lineno = line_at(starts, cursor);
                let snippet = trim_chars(trimmed, 240);
                let key = (lineno, snippet.clone());
                if seen.insert(key) {
                    hits.push((lineno, snippet));
                }
            }
            cursor += raw_line.len();
        }
    }

    while idx < bytes.len() {
        let byte = bytes[idx];
        match state {
            "code" => {
                if matches!(byte, b'\'' | b'"' | b'`') {
                    idx = skip_string(bytes, idx);
                } else if allow_hash && byte == b'#' {
                    state = "line";
                    seg_start = idx;
                    idx += 1;
                } else if allow_slash
                    && starts_with_at(bytes, idx, b"//")
                    && !(allow_html && idx > 0 && bytes[idx - 1] == b':')
                {
                    state = "line";
                    seg_start = idx;
                    idx += 2;
                } else if allow_block && starts_with_at(bytes, idx, b"/*") {
                    state = "block";
                    seg_start = idx;
                    idx += 2;
                } else if allow_html && starts_with_at(bytes, idx, b"<!--") {
                    state = "html";
                    seg_start = idx;
                    idx += 4;
                } else {
                    idx += 1;
                }
            }
            "line" => {
                if byte == b'\n' {
                    record(text, &starts, seg_start, idx, &mut hits, &mut seen);
                    state = "code";
                }
                idx += 1;
            }
            "block" => {
                if starts_with_at(bytes, idx, b"*/") {
                    record(text, &starts, seg_start, idx + 2, &mut hits, &mut seen);
                    state = "code";
                    idx += 2;
                } else {
                    idx += 1;
                }
            }
            "html" => {
                if starts_with_at(bytes, idx, b"-->") {
                    record(text, &starts, seg_start, idx + 3, &mut hits, &mut seen);
                    state = "code";
                    idx += 3;
                } else {
                    idx += 1;
                }
            }
            _ => idx += 1,
        }
    }
    if state != "code" {
        record(text, &starts, seg_start, bytes.len(), &mut hits, &mut seen);
    }
    hits
}

fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$'
}

fn is_ident_continue(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}

fn is_dictionary_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    DICT_TOKENS.iter().any(|token| upper.contains(token))
}

fn skip_type_annotation(bytes: &[u8], colon: usize) -> Option<usize> {
    let mut idx = colon + 1;
    let mut angle = 0usize;
    let mut brace = 0usize;
    let mut bracket = 0usize;
    let mut paren = 0usize;
    while idx < bytes.len() {
        let byte = bytes[idx];
        if matches!(byte, b'\'' | b'"' | b'`') {
            idx = skip_string(bytes, idx);
            continue;
        }
        if byte == b'/' && starts_with_at(bytes, idx, b"//") {
            idx = skip_line_comment(bytes, idx + 2);
            continue;
        }
        if byte == b'/' && starts_with_at(bytes, idx, b"/*") {
            idx = skip_block_comment(bytes, idx, b"*/");
            continue;
        }
        if starts_with_at(bytes, idx, b"=>") {
            idx += 2;
            continue;
        }
        let nested = angle + brace + bracket + paren;
        match byte {
            b'<' => angle += 1,
            b'>' if angle > 0 => angle -= 1,
            b'{' => brace += 1,
            b'}' if brace > 0 => brace -= 1,
            b'[' => bracket += 1,
            b']' if bracket > 0 => bracket -= 1,
            b'(' => paren += 1,
            b')' if paren > 0 => paren -= 1,
            b'=' if nested == 0 => return Some(idx),
            b';' if nested == 0 => return None,
            _ => {}
        }
        idx += 1;
    }
    None
}

fn find_dict_defs(text: &str) -> Vec<(String, usize)> {
    let bytes = text.as_bytes();
    let mut idx = 0usize;
    let mut defs = Vec::new();
    while idx < bytes.len() {
        let byte = bytes[idx];
        if matches!(byte, b'\'' | b'"' | b'`') {
            idx = skip_string(bytes, idx);
            continue;
        }
        if byte == b'/' && starts_with_at(bytes, idx, b"//") {
            idx = skip_line_comment(bytes, idx + 2);
            continue;
        }
        if byte == b'/' && starts_with_at(bytes, idx, b"/*") {
            idx = skip_block_comment(bytes, idx, b"*/");
            continue;
        }
        if is_ident_start(byte) {
            let start = idx;
            while idx < bytes.len() && is_ident_continue(bytes[idx]) {
                idx += 1;
            }
            let name = &text[start..idx];
            let mut j = idx;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b':' {
                match skip_type_annotation(bytes, j) {
                    Some(eq) => j = eq,
                    None => continue,
                }
            }
            if j < bytes.len() && bytes[j] == b'=' {
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'{' && is_dictionary_name(name) {
                    defs.push((name.to_string(), j));
                }
            }
            continue;
        }
        idx += 1;
    }
    defs
}

fn locale_blocks(obj_inner: &str, base_offset: usize) -> BTreeMap<String, (String, usize)> {
    let bytes = obj_inner.as_bytes();
    let mut idx = 0usize;
    let mut depth = 0usize;
    let mut blocks = BTreeMap::new();
    while idx < bytes.len() {
        let byte = bytes[idx];
        if matches!(byte, b'\'' | b'"' | b'`') {
            idx = skip_string(bytes, idx);
            continue;
        }
        if byte == b'/' && starts_with_at(bytes, idx, b"//") {
            idx = skip_line_comment(bytes, idx + 2);
            continue;
        }
        if byte == b'/' && starts_with_at(bytes, idx, b"/*") {
            idx = skip_block_comment(bytes, idx, b"*/");
            continue;
        }
        if byte == b'{' {
            depth += 1;
            idx += 1;
            continue;
        }
        if byte == b'}' {
            depth = depth.saturating_sub(1);
            idx += 1;
            continue;
        }
        if depth == 0 && is_ident_start(byte) {
            let start = idx;
            while idx < bytes.len() && is_ident_continue(bytes[idx]) {
                idx += 1;
            }
            let key = &obj_inner[start..idx];
            if key.eq_ignore_ascii_case("zh") || key.eq_ignore_ascii_case("en") {
                let mut j = idx;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b':' {
                    j += 1;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < bytes.len() && bytes[j] == b'{' {
                        if let Some(close) = find_matching_brace(obj_inner, j) {
                            let inner = obj_inner[j + 1..close].to_string();
                            let abs = base_offset + j + 1;
                            blocks.insert(key.to_ascii_lowercase(), (inner, abs));
                        }
                        continue;
                    }
                }
            }
            continue;
        }
        idx += 1;
    }
    blocks
}

fn parse_flat_entries(
    block: &str,
    abs_offset: usize,
    starts: &[usize],
) -> BTreeMap<String, (String, usize)> {
    let bytes = block.as_bytes();
    let mut idx = 0usize;
    let mut entries = BTreeMap::new();
    while idx < bytes.len() {
        let byte = bytes[idx];
        if byte.is_ascii_whitespace() || byte == b',' {
            idx += 1;
            continue;
        }
        if byte == b'/' && starts_with_at(bytes, idx, b"//") {
            idx = skip_line_comment(bytes, idx + 2);
            continue;
        }
        if byte == b'/' && starts_with_at(bytes, idx, b"/*") {
            idx = skip_block_comment(bytes, idx, b"*/");
            continue;
        }
        let key_start = idx;
        let key: String;
        if byte == b'\'' || byte == b'"' {
            let end = skip_string(bytes, idx);
            let raw = &block[idx..end];
            key = if raw.len() >= 2 {
                raw[1..raw.len() - 1].to_string()
            } else {
                String::new()
            };
            idx = end;
        } else if is_ident_continue(byte) {
            while idx < bytes.len() && is_ident_continue(bytes[idx]) {
                idx += 1;
            }
            key = block[key_start..idx].to_string();
        } else {
            idx += 1;
            continue;
        }
        if key.is_empty() {
            continue;
        }
        let lineno = line_at(starts, abs_offset + key_start);
        let mut j = idx;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if j >= bytes.len() || bytes[j] != b':' {
            idx = j;
            continue;
        }
        j += 1;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        let val_start = j;
        let mut depth = 0usize;
        while j < bytes.len() {
            let cur = bytes[j];
            if matches!(cur, b'\'' | b'"' | b'`') {
                j = skip_string(bytes, j);
                continue;
            }
            if matches!(cur, b'{' | b'[' | b'(') {
                depth += 1;
            } else if matches!(cur, b'}' | b']' | b')') {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            } else if cur == b',' && depth == 0 {
                break;
            }
            j += 1;
        }
        let mut raw = block[val_start..j].trim().to_string();
        let quoted_single = raw.len() >= 2 && raw.starts_with('\'') && raw.ends_with('\'');
        let quoted_double = raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"');
        if quoted_single || quoted_double {
            raw = raw[1..raw.len() - 1].trim().to_string();
        }
        entries.insert(key, (raw, lineno));
        idx = j;
    }
    entries
}

fn scan_comments(rel: &str, text: &str, ext: &str, findings: &mut Vec<Finding>) {
    for (lineno, snippet) in comment_hits(text, ext) {
        findings.push(make_finding(
            rel,
            lineno,
            "comment_chinese",
            &snippet,
            "error",
            "Chinese characters found in a code comment.",
            "Move this string into the zh dictionary and keep the comment in English.",
        ));
    }
}

fn scan_dictionaries(rel: &str, text: &str, starts: &[usize], findings: &mut Vec<Finding>) {
    for (name, open_idx) in find_dict_defs(text) {
        let close_idx = match find_matching_brace(text, open_idx) {
            Some(pos) => pos,
            None => continue,
        };
        let obj_inner = &text[open_idx + 1..close_idx];
        let blocks = locale_blocks(obj_inner, open_idx + 1);
        if !blocks.contains_key("zh") || !blocks.contains_key("en") {
            findings.push(make_finding(
                rel,
                line_at(starts, open_idx),
                "dict_alignment",
                &name,
                "error",
                "Dictionary is missing a zh or en locale block.",
                "Define both zh and en locale blocks with identical keys.",
            ));
            continue;
        }
        let (zh_inner, zh_abs) = &blocks["zh"];
        let (en_inner, en_abs) = &blocks["en"];
        let zh_entries = parse_flat_entries(zh_inner, *zh_abs, starts);
        let en_entries = parse_flat_entries(en_inner, *en_abs, starts);
        let zh_keys: BTreeSet<&String> = zh_entries.keys().collect();
        let en_keys: BTreeSet<&String> = en_entries.keys().collect();
        for key in zh_keys.difference(&en_keys) {
            let lineno = zh_entries[*key].1;
            let escaped = escape_text(key);
            findings.push(make_finding(
                rel,
                lineno,
                "dict_alignment",
                key,
                "error",
                &format!("Key '{}' exists in zh but is missing from en.", escaped),
                &format!("Add key '{}' to the en dictionary with an English value.", escaped),
            ));
        }
        for key in en_keys.difference(&zh_keys) {
            let lineno = en_entries[*key].1;
            let escaped = escape_text(key);
            findings.push(make_finding(
                rel,
                lineno,
                "dict_alignment",
                key,
                "error",
                &format!("Key '{}' exists in en but is missing from zh.", escaped),
                &format!("Add key '{}' to the zh dictionary or remove it from en.", escaped),
            ));
        }
        for (locale, entries) in [("zh", &zh_entries), ("en", &en_entries)] {
            for (key, (value, lineno)) in entries {
                if value.is_empty() {
                    let escaped = escape_text(key);
                    findings.push(make_finding(
                        rel,
                        *lineno,
                        "dict_alignment",
                        key,
                        "error",
                        &format!("Empty value for key '{}' in the {} dictionary.", escaped, locale),
                        &format!(
                            "Provide a non-empty value for key '{}' in the {} dictionary.",
                            escaped, locale
                        ),
                    ));
                }
            }
        }
    }
}

fn file_stem(name: &str) -> &str {
    match name.rfind('.') {
        Some(idx) if idx > 0 => &name[..idx],
        _ => name,
    }
}

fn contains_pinyin(stem: &str) -> bool {
    let lower = stem.to_ascii_lowercase();
    PINYIN_TOKENS.iter().any(|token| lower.contains(token))
}

fn scan_paths(rel_paths: &[String], findings: &mut Vec<Finding>) {
    for rel in rel_paths {
        let parts: Vec<&str> = rel.split('/').collect();
        let last = *parts.last().unwrap_or(&"");
        if parts.iter().any(|part| has_han(part)) {
            let offending = parts.iter().copied().find(|part| has_han(part)).unwrap_or(last);
            findings.push(make_finding(
                rel,
                0,
                "facade_chinese",
                offending,
                "error",
                "File or directory name contains Chinese characters.",
                "Rename this path to an English ASCII identifier.",
            ));
            continue;
        }
        let stem = file_stem(last);
        if !stem.is_empty() && contains_pinyin(stem) {
            findings.push(make_finding(
                rel,
                0,
                "facade_chinese",
                stem,
                "warning",
                "Suspected pinyin-style name; public names should be English.",
                "Rename this path to a clear English identifier if it is public-facing.",
            ));
        }
    }
}

fn parse_title(line: &str) -> Option<&str> {
    if !line.starts_with('#') {
        return None;
    }
    let rest = &line[1..];
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let title = rest.trim();
    if title.is_empty() {
        None
    } else {
        Some(title)
    }
}

fn parse_facade_field(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim();
    let colon = trimmed.find(':')?;
    let name = trimmed[..colon].trim();
    let value = trimmed[colon + 1..].trim();
    if name.eq_ignore_ascii_case("description") || name.eq_ignore_ascii_case("topics") {
        Some((name, value))
    } else {
        None
    }
}

fn parse_copyright_holder(line: &str) -> Option<&str> {
    let trimmed = line.trim();
    let bytes = trimmed.as_bytes();
    if !trimmed.get(..9).map_or(false, |prefix| prefix.eq_ignore_ascii_case("copyright")) {
        return None;
    }
    let mut idx = 9;
    while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
        idx += 1;
    }
    if trimmed
        .get(idx..idx + 3)
        .map_or(false, |mark| mark.eq_ignore_ascii_case("(c)"))
    {
        idx += 3;
        while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
    }
    let year_start = idx;
    while idx < bytes.len() && bytes[idx].is_ascii_digit() {
        idx += 1;
    }
    if idx - year_start != 4 {
        return None;
    }
    if idx + 1 < bytes.len() && bytes[idx] == b'-' {
        let second_start = idx + 1;
        let mut j = second_start;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j - second_start == 4 {
            idx = j;
        }
    }
    while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
        idx += 1;
    }
    let holder = trimmed[idx..].trim();
    if holder.is_empty() {
        None
    } else {
        Some(holder)
    }
}

fn scan_facade_lines(rel: &str, text: &str, findings: &mut Vec<Finding>) {
    let lines: Vec<&str> = text.lines().collect();
    let base = rel.rsplit('/').next().unwrap_or(rel).to_ascii_lowercase();
    let is_readme = base == "readme.md" || base.starts_with("readme.");
    let is_license = base.starts_with("license");
    let first_title = lines.iter().position(|line| parse_title(line).is_some());
    for (idx, line) in lines.iter().enumerate() {
        let lineno = idx + 1;
        if is_readme {
            if let Some(title) = parse_title(line) {
                if first_title == Some(idx) && has_han(title) {
                    findings.push(make_finding(
                        rel,
                        lineno,
                        "facade_chinese",
                        title,
                        "error",
                        "README main title contains Chinese characters.",
                        "Rewrite the README main title in English and keep Chinese in the later description section.",
                    ));
                }
            }
            if let Some((name, value)) = parse_facade_field(line) {
                if has_han(value) {
                    findings.push(make_finding(
                        rel,
                        lineno,
                        "facade_chinese",
                        line.trim(),
                        "error",
                        &format!("{} line contains Chinese characters.", name),
                        &format!("Translate this {} line into English.", name),
                    ));
                }
            }
        }
        if is_license {
            if let Some(holder) = parse_copyright_holder(line) {
                if has_han(holder) {
                    findings.push(make_finding(
                        rel,
                        lineno,
                        "facade_chinese",
                        line.trim(),
                        "error",
                        "LICENSE holder line contains Chinese characters.",
                        "Use an English ASCII copyright holder name in LICENSE.",
                    ));
                }
            }
        }
    }
}

fn is_heading_with(line: &str, name: &str) -> bool {
    let trimmed = line.trim_start();
    let hashes = trimmed.bytes().take_while(|&byte| byte == b'#').count();
    if !(1..=6).contains(&hashes) {
        return false;
    }
    if !trimmed[hashes..].starts_with(char::is_whitespace) {
        return false;
    }
    let rest = trimmed[hashes..].trim_start();
    let needle = name.to_ascii_lowercase();
    if !rest.to_ascii_lowercase().starts_with(&needle) {
        return false;
    }
    match rest.as_bytes().get(needle.len()) {
        None => true,
        Some(byte) => !byte.is_ascii_alphanumeric(),
    }
}

fn is_any_heading(line: &str) -> bool {
    let trimmed = line.trim_start();
    let hashes = trimmed.bytes().take_while(|&byte| byte == b'#').count();
    (1..=6).contains(&hashes)
        && trimmed[hashes..].starts_with(char::is_whitespace)
        && !trimmed[hashes..].trim().is_empty()
}

fn is_metadata_field(line: &str) -> bool {
    let trimmed = line.trim();
    for field in ["repo name", "description", "topics", "visibility"] {
        if let Some(prefix) = trimmed.get(..field.len()) {
            if prefix.eq_ignore_ascii_case(field)
                && trimmed.as_bytes().get(field.len()) == Some(&b':')
            {
                return true;
            }
        }
    }
    false
}

fn has_three_ascii_letters(line: &str) -> bool {
    let mut run = 0usize;
    for byte in line.bytes() {
        if byte.is_ascii_alphabetic() {
            run += 1;
            if run >= 3 {
                return true;
            }
        } else {
            run = 0;
        }
    }
    false
}

struct Sections {
    english: Option<usize>,
    chinese: Option<usize>,
    metadata: Option<usize>,
    metadata_heading: Option<usize>,
}

fn readme_sections(lines: &[&str]) -> Sections {
    let chinese = lines.iter().position(|line| has_han(line));
    let english_heading = lines
        .iter()
        .position(|line| is_heading_with(line, "English"));
    let english = if let Some(idx) = english_heading {
        Some(idx)
    } else {
        let limit = chinese.unwrap_or(lines.len());
        let has_prose = lines[..limit].iter().any(|line| {
            !line.trim().is_empty() && !is_any_heading(line) && has_three_ascii_letters(line)
        });
        if has_prose {
            Some(0)
        } else {
            None
        }
    };
    let metadata_heading = lines
        .iter()
        .position(|line| is_heading_with(line, "Publishing metadata"));
    let metadata_field = lines.iter().position(|line| is_metadata_field(line));
    let metadata = metadata_heading.or(metadata_field);
    Sections {
        english,
        chinese,
        metadata,
        metadata_heading,
    }
}

fn scan_readme_structure(
    rel: &str,
    lines: &[&str],
    findings: &mut Vec<Finding>,
) -> (Option<usize>, Option<usize>) {
    let sec = readme_sections(lines);
    let fix = "Reorder README.md so the English section comes first, the Chinese description second, and Publishing metadata last.";
    let first = lines.first().copied().unwrap_or("");
    if sec.english.is_none() {
        findings.push(make_finding(
            rel,
            1,
            "readme_bilingual",
            first,
            "warning",
            "Missing English section before the Chinese description.",
            "Add an English section at the top of README.md.",
        ));
    }
    if sec.chinese.is_none() {
        findings.push(make_finding(
            rel,
            1,
            "readme_bilingual",
            first,
            "warning",
            "Missing Chinese description section.",
            "Add a Chinese description section after the English section.",
        ));
    }
    if sec.metadata.is_none() {
        findings.push(make_finding(
            rel,
            1,
            "readme_bilingual",
            first,
            "warning",
            "Missing Publishing metadata section.",
            "Add a final Publishing metadata section with Repo name, Description, Topics, and Visibility.",
        ));
    }
    if let (Some(eng), Some(chn)) = (sec.english, sec.chinese) {
        if eng >= chn {
            findings.push(make_finding(
                rel,
                chn + 1,
                "readme_bilingual",
                lines[chn],
                "warning",
                "Section order error: English must precede the Chinese description.",
                fix,
            ));
        }
    }
    if let (Some(chn), Some(meta)) = (sec.chinese, sec.metadata) {
        if chn >= meta {
            findings.push(make_finding(
                rel,
                chn + 1,
                "readme_bilingual",
                lines[chn],
                "warning",
                "Section order error: Chinese description must precede Publishing metadata.",
                fix,
            ));
        }
    }
    if let Some(meta) = sec.metadata {
        let trailing_heading = (meta + 1..lines.len()).find(|&i| is_any_heading(lines[i]));
        let trailing_han = (meta + 1..lines.len())
            .find(|&i| has_han(lines[i]) && !is_metadata_field(lines[i]));
        if let Some(bad) = trailing_heading.or(trailing_han) {
            findings.push(make_finding(
                rel,
                bad + 1,
                "readme_bilingual",
                lines[bad],
                "warning",
                "Publishing metadata must be the final section.",
                fix,
            ));
        }
        if sec.metadata_heading.is_none() {
            findings.push(make_finding(
                rel,
                meta + 1,
                "readme_bilingual",
                lines[meta],
                "warning",
                "Publishing metadata section heading is missing.",
                "Add a '## Publishing metadata' heading above the metadata fields.",
            ));
        }
    }
    (sec.chinese, sec.metadata)
}

const GLOSSARY_MISSING: &str = "GLOSSARY.md not found next to the executable, in the scanned directory, or in the current directory.";

fn candidate_glossary_paths(target: Option<&Path>) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Ok(exe) = env::current_exe() {
        let mut dir = exe.parent();
        while let Some(parent) = dir {
            paths.push(parent.join("GLOSSARY.md"));
            dir = parent.parent();
        }
    }
    if let Some(target) = target {
        let dir = if target.is_dir() {
            target
        } else {
            target.parent().unwrap_or(target)
        };
        paths.push(dir.join("GLOSSARY.md"));
    }
    if let Ok(cwd) = env::current_dir() {
        paths.push(cwd.join("GLOSSARY.md"));
    }
    paths
}

fn find_glossary_in(paths: &[PathBuf]) -> Option<PathBuf> {
    paths.iter().find(|path| path.is_file()).cloned()
}

fn find_glossary_path(target: Option<&Path>) -> Option<PathBuf> {
    find_glossary_in(&candidate_glossary_paths(target))
}

fn parse_glossary(text: &str) -> Vec<(String, String)> {
    let mut terms = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('|') {
            continue;
        }
        let inner = trimmed.trim_start_matches('|').trim_end_matches('|');
        let cells: Vec<&str> = inner.split('|').map(str::trim).collect();
        if cells.len() < 2 {
            continue;
        }
        let english = cells[0];
        let chinese = cells[1];
        if english.is_empty() || chinese.is_empty() {
            continue;
        }
        if english.eq_ignore_ascii_case("english") {
            continue;
        }
        if english.chars().all(|ch| matches!(ch, '-' | ':' | ' ')) {
            continue;
        }
        for piece in chinese.split(|ch| matches!(ch, '/' | ',' | '、' | '，' | '；' | ';')) {
            let piece = piece.trim();
            if has_han(piece) {
                terms.push((english.to_string(), piece.to_string()));
            }
        }
    }
    terms
}

fn load_glossary(target: Option<&Path>) -> Result<Vec<(String, String)>, String> {
    let path = find_glossary_path(target).ok_or_else(|| GLOSSARY_MISSING.to_string())?;
    let text = fs::read_to_string(path)
        .map_err(|_| "Cannot read GLOSSARY.md.".to_string())?;
    Ok(parse_glossary(&text))
}

fn scan_glossary_terms(
    rel: &str,
    lines: &[&str],
    chinese_index: Option<usize>,
    metadata_index: Option<usize>,
    terms: &[(String, String)],
    findings: &mut Vec<Finding>,
) {
    let start = match chinese_index {
        Some(idx) => idx,
        None => return,
    };
    let end = metadata_index.unwrap_or(lines.len()).min(lines.len());
    let mut seen: BTreeSet<(usize, String, String)> = BTreeSet::new();
    for idx in start..end {
        for (english, chinese) in terms {
            if lines[idx].contains(chinese) && seen.insert((idx, english.clone(), chinese.clone())) {
                findings.push(make_finding(
                    rel,
                    idx + 1,
                    "glossary_term",
                    chinese,
                    "warning",
                    &format!("Glossary suggests '{}' for this term.", escape_text(english)),
                    &format!(
                        "Use '{}' instead of this Chinese term in English-facing text.",
                        escape_text(english)
                    ),
                ));
            }
        }
    }
}

fn collect_paths(target: &Path) -> Vec<String> {
    let mut paths = Vec::new();
    if target.is_file() {
        paths.push(target.file_name().unwrap_or_default().to_string_lossy().into_owned());
        return paths;
    }

    fn walk(dir: &Path, base: &Path, out: &mut Vec<String>) {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(_) => return,
        };
        for entry in entries.flatten() {
            let file_type = match entry.file_type() {
                Ok(kind) => kind,
                Err(_) => continue,
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            if file_type.is_dir() {
                if SKIP_DIRS.contains(&name.as_str()) {
                    continue;
                }
                walk(&path, base, out);
            } else if file_type.is_file() {
                let rel = path.strip_prefix(base).unwrap_or(&path);
                let text = rel.to_string_lossy().replace('\\', "/");
                out.push(text);
            }
        }
    }

    walk(target, target, &mut paths);
    paths.sort();
    paths
}

fn scan(target: &Path) -> Result<Vec<Finding>, String> {
    let mut findings = Vec::new();
    let terms = load_glossary(Some(target))?;
    let rel_paths = collect_paths(target);
    scan_paths(&rel_paths, &mut findings);

    for rel in &rel_paths {
        let full = if target.is_file() {
            target.to_path_buf()
        } else {
            let mut path = target.to_path_buf();
            for part in rel.split('/') {
                path.push(part);
            }
            path
        };
        let text = match fs::read_to_string(&full) {
            Ok(text) => text,
            Err(_) => continue,
        };
        let starts = line_starts(&text);
        let ext = full
            .extension()
            .map(|ext| format!(".{}", ext.to_string_lossy()))
            .unwrap_or_default()
            .to_ascii_lowercase();
        if comment_flags(&ext).is_some() {
            scan_comments(rel, &text, &ext, &mut findings);
        }
        if matches!(ext.as_str(), ".js" | ".ts" | ".jsx" | ".tsx" | ".vue" | ".py" | ".rs") {
            scan_dictionaries(rel, &text, &starts, &mut findings);
        }
        let base = rel.rsplit('/').next().unwrap_or(rel).to_ascii_lowercase();
        if base == "readme.md" || base.starts_with("readme.") || base.starts_with("license") {
            scan_facade_lines(rel, &text, &mut findings);
        }
    }

    let root_readme: Option<PathBuf> = if target.is_file() {
        if target
            .file_name()
            .map_or(false, |name| name.to_string_lossy().eq_ignore_ascii_case("readme.md"))
        {
            Some(target.to_path_buf())
        } else {
            None
        }
    } else {
        let candidate = target.join("README.md");
        if candidate.is_file() {
            Some(candidate)
        } else {
            None
        }
    };

    match root_readme {
        None => {
            findings.push(make_finding(
                "README.md",
                1,
                "readme_bilingual",
                "",
                "warning",
                "Missing README.md at the scan root.",
                "Add a bilingual README.md with English first, Chinese second, and Publishing metadata last.",
            ));
        }
        Some(path) => {
            let rel = path.file_name().unwrap_or_default().to_string_lossy().replace('\\', "/");
            let text = fs::read_to_string(&path).unwrap_or_default();
            let lines: Vec<&str> = text.lines().collect();
            let (chinese, metadata) = scan_readme_structure(&rel, &lines, &mut findings);
            scan_glossary_terms(&rel, &lines, chinese, metadata, &terms, &mut findings);
        }
    }

    findings.sort_by(|a, b| {
        (&a.file, a.line, a.rule, &a.snippet).cmp(&(&b.file, b.line, b.rule, &b.snippet))
    });
    Ok(findings)
}

fn render_default(findings: &[Finding], fix_hint: bool) -> String {
    let mut lines = Vec::new();
    for item in findings {
        let mut parts = vec![
            format!("file: {}", escape_text(&item.file)),
            format!("line: {}", item.line),
            format!("rule: {}", item.rule),
            format!("severity: {}", item.severity),
            format!("snippet: {}", escape_text(&item.snippet)),
            format!("hint: {}", item.hint),
        ];
        if fix_hint {
            parts.push(format!("fix_hint: {}", item.fix_hint));
        }
        lines.push(parts.join(" | "));
    }
    lines.join("\n")
}

fn render_json(findings: &[Finding], fix_hint: bool) -> String {
    let mut objects = Vec::new();
    for item in findings {
        let mut fields = vec![
            format!("\"file\": \"{}\"", json_escape(&item.file)),
            format!("\"line\": {}", item.line),
            format!("\"rule\": \"{}\"", json_escape(item.rule)),
            format!("\"snippet\": \"{}\"", json_escape(&item.snippet)),
            format!("\"severity\": \"{}\"", json_escape(item.severity)),
            format!("\"hint\": \"{}\"", json_escape(&item.hint)),
        ];
        if fix_hint {
            fields.push(format!("\"fix_hint\": \"{}\"", json_escape(&item.fix_hint)));
        }
        objects.push(format!("{{{}}}", fields.join(", ")));
    }
    format!("[{}]", objects.join(", "))
}

fn parse_args(args: &[String]) -> Result<Opts, String> {
    let mut opts = Opts {
        json: false,
        fix_hint: false,
        glossary: false,
        help: false,
        path: ".".to_string(),
    };
    let mut positionals = Vec::new();
    for arg in args {
        match arg.as_str() {
            "--json" => opts.json = true,
            "--fix-hint" => opts.fix_hint = true,
            "--glossary" => opts.glossary = true,
            "-h" | "--help" => opts.help = true,
            _ if arg.starts_with('-') => return Err(format!("unknown option '{}'.", arg)),
            _ => positionals.push(arg.clone()),
        }
    }
    if positionals.len() > 1 {
        return Err("expected at most one PATH argument.".to_string());
    }
    if positionals.len() == 1 {
        opts.path = positionals[0].clone();
    }
    if !Path::new(&opts.path).exists() {
        return Err(format!("PATH does not exist: {}", escape_text(&opts.path)));
    }
    Ok(opts)
}

fn exit_code(findings: &[Finding]) -> i32 {
    if findings.iter().any(|item| item.severity == "error") {
        1
    } else {
        0
    }
}

fn run(args: Vec<String>) -> i32 {
    let opts = match parse_args(&args) {
        Ok(opts) => opts,
        Err(err) => {
            eprintln!("Error: {}\n{}", err, USAGE);
            return 2;
        }
    };
    if opts.help {
        println!("{}", USAGE);
        return 0;
    }
    if opts.glossary {
        let terms = match load_glossary(None) {
            Ok(terms) => terms,
            Err(err) => {
                eprintln!("Error: {}", err);
                return 2;
            }
        };
        println!("English term | Chinese equivalent (escaped)");
        for (english, chinese) in terms {
            println!("{} | {}", escape_text(&english), escape_text(&chinese));
        }
        return 0;
    }
    let findings = match scan(Path::new(&opts.path)) {
        Ok(findings) => findings,
        Err(err) => {
            eprintln!("Error: {}", err);
            return 2;
        }
    };
    if opts.json {
        println!("{}", render_json(&findings, opts.fix_hint));
    } else {
        let output = render_default(&findings, opts.fix_hint);
        if !output.is_empty() {
            println!("{}", output);
        }
    }
    exit_code(&findings)
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    process::exit(run(args));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join(name)
    }

    #[test]
    fn escaping_produces_ascii_only() {
        assert_eq!(escape_text("ab\u{4e2d}\u{6587}"), "ab\\u4e2d\\u6587");
        assert_eq!(escape_text("plain ASCII"), "plain ASCII");
        assert!(escape_text("\u{4e2d}\u{6587}").is_ascii());
        assert!(has_han("\u{4e2d}\u{6587}"));
        assert!(!has_han("plain ASCII"));
    }

    #[test]
    fn comments_cover_all_markers_and_ignore_strings() {
        let py = "# \u{6ce8}\u{91ca}\nvalue = \"\u{4e2d}\u{6587}\"\n";
        let hits = comment_hits(py, ".py");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, 1);

        let js = "// \u{6ce8}\u{91ca}\nconst a = \"\u{4e2d}\u{6587}\";\n/* \u{5757}\u{6ce8}\u{91ca} */\n";
        let hits = comment_hits(js, ".js");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].0, 1);
        assert_eq!(hits[1].0, 3);

        let html = "<!-- \u{6ce8}\u{91ca} -->\n<p>\u{4e2d}\u{6587}</p>\n";
        let hits = comment_hits(html, ".html");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, 1);

        let css = "body { content: \"/* \u{4e2d}\u{6587} */\"; }\n";
        assert!(comment_hits(css, ".css").is_empty());
    }

    #[test]
    fn dictionary_checks_missing_extra_and_empty() {
        let text = "const LANGS = {\n  zh: { a: \"\u{4e00}\", b: \"\u{4e8c}\", c: \"\" },\n  en: { a: \"One\", d: \"Four\" },\n};\n";
        let starts = line_starts(text);
        let mut findings = Vec::new();
        scan_dictionaries("app.js", text, &starts, &mut findings);
        let rules: Vec<&str> = findings.iter().map(|item| item.rule).collect();
        assert_eq!(rules.len(), 4);
        assert!(rules.iter().all(|rule| *rule == "dict_alignment"));
        assert!(findings.iter().all(|item| item.severity == "error"));
    }

    #[test]
    fn facade_detects_chinese_and_pinyin_warning() {
        let mut findings = Vec::new();
        scan_paths(
            &[
                "src/\u{4e2d}\u{6587}.js".to_string(),
                "src/xiangmu.js".to_string(),
            ],
            &mut findings,
        );
        assert_eq!(findings.len(), 2);
        assert_eq!(findings[0].severity, "error");
        assert_eq!(findings[1].severity, "warning");

        let mut findings = Vec::new();
        scan_facade_lines("README.md", "# \u{4e2d}\u{6587}\nDescription: \u{4e2d}\u{6587}\nTopics: cli, \u{4e2d}\u{6587}\n", &mut findings);
        assert_eq!(findings.len(), 3);
        assert!(findings.iter().all(|item| item.rule == "facade_chinese" && item.severity == "error"));

        let mut findings = Vec::new();
        scan_facade_lines("LICENSE", "Copyright (c) 2026 \u{5f20}\u{4e09}\n", &mut findings);
        assert_eq!(findings.len(), 1);
    }

    #[test]
    fn readme_structure_and_glossary_suggestions() {
        let lines: Vec<&str> = vec![
            "## English",
            "Text here.",
            "## \u{4e2d}\u{6587}\u{8bf4}\u{660e}",
            "\u{6536}\u{4ef6}\u{7bb1}\u{4e00}\u{8bcd}\u{3002}",
            "## Publishing metadata",
            "Repo name: sample",
        ];
        let mut findings = Vec::new();
        let (chinese, metadata) = scan_readme_structure("README.md", &lines, &mut findings);
        assert!(findings.is_empty());
        assert_eq!(chinese, Some(2));
        assert_eq!(metadata, Some(4));
        let terms = vec![("Inbox".to_string(), "\u{6536}\u{4ef6}\u{7bb1}".to_string())];
        scan_glossary_terms("README.md", &lines, chinese, metadata, &terms, &mut findings);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].rule, "glossary_term");
        assert_eq!(findings[0].severity, "warning");
        assert!(findings[0].hint.contains("Inbox"));

        let wrong: Vec<&str> = vec![
            "## \u{4e2d}\u{6587}\u{8bf4}\u{660e}",
            "\u{4e00}\u{6bb5}\u{6587}\u{5b57}\u{3002}",
            "## English",
            "English text.",
            "## Publishing metadata",
        ];
        let mut findings = Vec::new();
        scan_readme_structure("README.md", &wrong, &mut findings);
        assert!(findings.iter().any(|item| item.hint.contains("Section order error")));
    }

    #[test]
    fn glossary_has_fifty_entries_and_missing_is_explicit() {
        let terms = load_glossary(None).unwrap();
        assert_eq!(terms.len(), 50);
        assert!(terms.iter().any(|(en, _)| en == "Inbox"));
        assert!(terms.iter().any(|(en, _)| en == "Corner radius"));

        let bogus = vec![
            fixture("clean").join("NO_GLOSSARY.md"),
            fixture("dirty").join("NO_GLOSSARY.md"),
        ];
        assert_eq!(find_glossary_in(&bogus), None);
        assert!(GLOSSARY_MISSING.contains("GLOSSARY.md"));
    }

    #[test]
    fn json_output_keeps_fixed_fields_and_raw_snippet() {
        let finding = make_finding(
            "a.js",
            1,
            "comment_chinese",
            "// \u{6ce8}\u{91ca}",
            "error",
            "hint",
            "fix",
        );
        let output = render_json(&[finding.clone()], false);
        assert!(output.contains("\"snippet\": \"// \u{6ce8}\u{91ca}\""));
        for field in FIXED_FIELDS {
            assert!(output.contains(&format!("\"{}\":", field)));
        }
        assert!(!output.contains("fix_hint"));
        let text = render_default(&[finding], true);
        assert!(text.is_ascii());
        assert!(text.contains("\\u6ce8\\u91ca"));
        assert!(text.contains("fix_hint: fix"));
    }

    #[test]
    fn dirty_and_clean_fixtures_match_expected_exit_codes() {
        let dirty = scan(&fixture("dirty")).unwrap();
        assert_eq!(exit_code(&dirty), 1);
        let rules: BTreeSet<&str> = dirty.iter().map(|item| item.rule).collect();
        assert_eq!(rules.len(), 5);
        assert!(render_default(&dirty, false).is_ascii());

        let clean = scan(&fixture("clean")).unwrap();
        assert_eq!(exit_code(&clean), 0);
        assert!(clean.is_empty());
    }

    #[test]
    fn argument_errors_use_english_usage() {
        assert_eq!(run(vec!["--bogus".to_string()]), 2);
        assert_eq!(
            parse_args(&[".".to_string(), ".".to_string()])
                .err()
                .unwrap(),
            "expected at most one PATH argument."
        );
        assert!(parse_args(&["--json".to_string()]).unwrap().json);
        assert_eq!(run(vec!["--help".to_string()]), 0);
        assert_eq!(run(vec!["-h".to_string()]), 0);
        assert_eq!(run(vec!["--bogus".to_string(), "--help".to_string()]), 2);
        assert_eq!(
            run(vec![".".to_string(), ".".to_string(), "--help".to_string()]),
            2
        );
    }

    #[test]
    fn html_inline_slash_comments_are_detected() {
        let html = "<script>// \u{6ce8}\u{91ca}</script>\n<a href=\"https://example.com/\">ok</a>\n";
        let hits = comment_hits(html, ".html");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, 1);
        assert!(hits[0].1.chars().any(is_han));
    }

    #[test]
    fn typed_dictionary_definitions_are_detected() {
        let text = concat!(
            "export const LANGS: Record<string, Record<string, string>> = {\n",
            "  zh: { a: \"\u{4e00}\", b: \"\u{4e8c}\" },\n",
            "  en: { a: \"One\" },\n",
            "};\n",
        );
        let starts = line_starts(text);
        let mut findings = Vec::new();
        scan_dictionaries("app.ts", text, &starts, &mut findings);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].rule, "dict_alignment");
        assert_eq!(findings[0].severity, "error");
        assert!(findings[0].hint.contains("b"));
    }
}
