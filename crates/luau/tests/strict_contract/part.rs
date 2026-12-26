use super::*;

#[test]
fn strict_byte_string_literals_execute_exact_bytes() {
    let source = strict_source(
        r#"
use noctalia_rs::Bytes;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let empty: &[u8] = b"";
    let plain: &[u8] = b"hello";
    let bom: &[u8] = b"\xef\xbb\xbf";
    let high: &[u8] = b"\xff\x80\x00a";
    let quoted: &[u8] = b"\"\\";
    let escaped: &[u8] = b"a\nb\r\t\0\x41\'";
    let bom_ok = bom == Bytes::new(vec![239u8, 187, 191]).as_bytes();
    let high_ok = high == Bytes::new(vec![255u8, 128, 0, 97]).as_bytes();
    let quoted_ok = quoted == Bytes::new(vec![34u8, 92]).as_bytes();
    let escaped_ok = escaped == Bytes::new(vec![97u8, 10, 98, 13, 9, 0, 65, 39]).as_bytes();
    let mut line: &[u8] = b"\xef\xbb\xbfhi";
    line = line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(line);
    let plain_line: &[u8] = b"hi";
    let kept = plain_line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(plain_line);
    let direct = b"\xff\x80\x00a";
    let mut total = 0u32;
    for byte in direct.iter() {
        total += u32::from(*byte);
    }
    let rest = b"\xef\xbb\xbfhi".strip_prefix(b"\xef\xbb\xbf").unwrap_or(b"");
    let mut rest_total = 0u32;
    for byte in rest.iter() {
        rest_total += u32::from(*byte);
    }
    Ok(vec![Op::log(format!(
        "{} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {}",
        empty.len(),
        plain.len(),
        bom.len(),
        high.len(),
        quoted.len(),
        escaped.len(),
        bom_ok,
        high_ok,
        quoted_ok,
        escaped_ok,
        line.len(),
        kept.len(),
        direct[0],
        direct[2],
        total,
        rest[0],
        rest_total
    ))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(
        log_message(&source),
        "0 5 3 4 2 8 true true true true 2 2 255 0 480 104 209",
        "{source}"
    );
}

#[test]
fn strict_raw_byte_string_literals_execute_exact_bytes() {
    let source = strict_source(
        r###"
use noctalia_rs::Bytes;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let raw: &[u8] = br#"a"\b"#;
    let hashed: &[u8] = br##"x"#y"##;
    let raw_ok = raw == Bytes::new(vec![97u8, 34, 92, 98]).as_bytes();
    let hashed_ok = hashed == Bytes::new(vec![120u8, 34, 35, 121]).as_bytes();
    Ok(vec![Op::log(format!(
        "{} {} {} {}",
        raw.len(),
        hashed.len(),
        raw_ok,
        hashed_ok
    ))])
}
"###,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "4 4 true true", "{source}");
}

#[test]
fn strict_rfind_on_a_strip_prefix_rest_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let found = "xxabcb".strip_prefix("xx").and_then(|rest| rest.rfind('b')).unwrap_or(99);
    let missing = "xxab".strip_prefix("xx").and_then(|rest| rest.rfind('z')).unwrap_or(99);
    let empty = "".strip_prefix("").and_then(|rest| rest.rfind('a')).unwrap_or(99);
    let multi = "xxaé".strip_prefix("xx").and_then(|rest| rest.rfind('é')).unwrap_or(99);
    Ok(vec![Op::log(format!("{} {} {} {}", found, missing, empty, multi))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "3 99 99 1", "{source}");
}

#[test]
fn strict_split_once_on_a_strip_prefix_rest_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let hit_parsed = "k=v=x".strip_prefix("k").and_then(|rest| rest.split_once('='));
    let hit = if let Some((a, b)) = hit_parsed { format!("{a}|{b}") } else { String::new() };
    let miss_parsed = "kabc".strip_prefix("k").and_then(|rest| rest.split_once('='));
    let miss = if let Some((a, b)) = miss_parsed { format!("{a}|{b}") } else { String::new() };
    let empty_parsed = "".strip_prefix("").and_then(|rest| rest.split_once('x'));
    let empty = if let Some((a, b)) = empty_parsed { format!("{a}|{b}") } else { String::new() };
    let sep_parsed = "xxab".strip_prefix("xx").and_then(|rest| rest.split_once(""));
    let empty_sep = if let Some((a, b)) = sep_parsed { format!("{a}|{b}") } else { String::new() };
    Ok(vec![Op::log(format!("{hit};{miss};{empty};{empty_sep}"))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "|v=x;;;|ab", "{source}");
}

#[test]
fn strict_rsplit_next_on_a_split_piece_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let hit_path = "c.txt?x".split('?').next().unwrap_or("");
    let hit = hit_path.rsplit('.').next().unwrap_or("");
    let miss_path = "abc?x".split('?').next().unwrap_or("");
    let miss = miss_path.rsplit('.').next().unwrap_or("");
    let empty_path = "".split('?').next().unwrap_or("");
    let empty = empty_path.rsplit('.').next().unwrap_or("");
    let multi_path = "aébéx?y".split('?').next().unwrap_or("");
    let multi = multi_path.rsplit('é').next().unwrap_or("");
    let mut out = String::new();
    out.push_str(hit);
    out.push_str(";");
    out.push_str(miss);
    out.push_str(";");
    out.push_str(empty);
    out.push_str(";");
    out.push_str(multi);
    Ok(vec![Op::log(out)])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "txt;abc;;x", "{source}");
}

#[test]
fn strict_split_next_twice_then_collect_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut parts = "a.b.c.d".split('.');
    let first = parts.next().unwrap_or("");
    let second = parts.next().unwrap_or("");
    let rest: Vec<&str> = parts.collect();
    let mut out = String::new();
    out.push_str(first);
    out.push_str(";");
    out.push_str(second);
    out.push_str(";");
    out.push_str(&rest.join("|"));
    Ok(vec![Op::log(out)])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "a;b;c|d", "{source}");
}

#[test]
fn strict_iter_next_does_not_consume_the_vec_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let values = vec![10, 20, 30];
    let mut it = values.iter();
    let first = it.next().copied().unwrap_or(0);
    let mut total = 0;
    for v in &values {
        total += *v;
    }
    let second = it.next().copied().unwrap_or(0);
    Ok(vec![Op::log(format!("{};{};{}", first, second, total))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "10;20;60", "{source}");
}

#[test]
fn strict_value_array_still_recognized_after_iter_next_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = json!([1, 2, 3]);
    let mut it = value.as_array().unwrap().iter();
    let first_ready = it.next().is_some();
    let second_ready = it.next().is_some();
    let rest: Vec<Value> = it.collect();
    let len = value.as_array().map(|a| a.len()).unwrap_or(0);
    Ok(vec![Op::log(format!("{};{};{};{}", first_ready, second_ready, len, rest.len()))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "true;true;3;1", "{source}");
}

#[test]
fn strict_bytes_next_twice_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut it = "aé".bytes();
    let first = it.next().unwrap_or(0);
    let second = it.next().unwrap_or(0);
    let third = it.next().unwrap_or(0);
    Ok(vec![Op::log(format!("{};{};{}", first, second, third))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "97;195;169", "{source}");
}

#[test]
fn strict_empty_split_next_twice_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut parts = "ab".split("");
    let first = parts.next().unwrap_or("z");
    let second = parts.next().unwrap_or("z");
    let mut out = String::new();
    out.push_str(first);
    out.push_str(";");
    out.push_str(second);
    Ok(vec![Op::log(out)])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), ";a", "{source}");
}

#[test]
fn strict_rev_and_bytes_iter_next_twice_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    use noctalia_rs::Utf8Text;
    let text = Utf8Text::new("aé");
    let mut reversed = vec![10, 20, 30].iter().rev();
    let r1 = reversed.next().copied().unwrap_or(0);
    let r2 = reversed.next().copied().unwrap_or(0);
    let mut bytes = text.as_bytes().iter();
    let b1 = bytes.next().copied().unwrap_or(0);
    let b2 = bytes.next().copied().unwrap_or(0);
    Ok(vec![Op::log(format!("{};{};{};{}", r1, r2, b1, b2))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "30;20;97;195", "{source}");
}

#[test]
fn strict_value_object_pair_loop_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = json!({"a": 1, "b": 2});
    let mut count = 0;
    let mut sum = 0;
    for (k, v) in value.as_object().unwrap().iter() {
        let _ = k;
        count += 1;
        sum += v.as_i64().unwrap_or(0);
    }
    Ok(vec![Op::log(format!("{};{}", count, sum))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "2;3", "{source}");
}

#[test]
fn strict_map_values_and_iter_next_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut map = HashMap::new();
    map.insert("b".to_owned(), 2);
    map.insert("a".to_owned(), 1);
    let mut values = map.values();
    let v1 = values.next().copied().unwrap_or(0);
    let v2 = values.next().copied().unwrap_or(0);
    let mut pairs = map.iter();
    let first_pair = pairs.next().is_some();
    let second_pair = pairs.next().is_some();
    Ok(vec![Op::log(format!("{};{};{};{}", v1, v2, first_pair, second_pair))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "1;2;true;true", "{source}");
}

#[test]
fn strict_empty_value_object_pair_loop_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = json!({});
    let mut count = 0;
    for (k, v) in value.as_object().unwrap().iter() {
        let _ = k;
        let _ = v;
        count += 1;
    }
    Ok(vec![Op::log(format!("{}", count))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "0", "{source}");
}

#[test]
fn strict_map_iter_enumerate_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut map = HashMap::new();
    map.insert("b".to_owned(), 2);
    map.insert("a".to_owned(), 1);
    let mut index_sum = 0;
    let mut seen = String::new();
    for (index, pair) in map.iter().enumerate() {
        let (k, v) = pair;
        index_sum += index;
        seen.push_str(k);
        seen.push_str(&v.to_string());
    }
    Ok(vec![Op::log(format!("{};{}", index_sum, seen))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "1;a1b2", "{source}");
}

#[test]
fn strict_split_at_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let (a, b) = "aébc".split_at(3);
    let (c, d) = "".split_at(0);
    let (e, f) = "éx".split_at(2);
    let mut out = String::new();
    out.push_str(a);
    out.push_str("|");
    out.push_str(b);
    out.push_str("|");
    out.push_str(c);
    out.push_str("|");
    out.push_str(d);
    out.push_str("|");
    out.push_str(e);
    out.push_str("|");
    out.push_str(f);
    Ok(vec![Op::log(out)])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "aé|bc|||é|x", "{source}");
}

#[test]
fn strict_split_inclusive_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut out = String::new();
    for part in "a\nbé\nc".split_inclusive('\n') {
        out.push_str(part);
        out.push_str("|");
    }
    let mut empty_parts = String::new();
    for part in "".split_inclusive('\n') {
        empty_parts.push_str(part);
        empty_parts.push_str("|");
    }
    let mut whole = String::new();
    for part in "éx".split_inclusive('\n') {
        whole.push_str(part);
        whole.push_str("|");
    }
    let mut empty_sep = String::new();
    for part in "abé".split_inclusive("") {
        empty_sep.push_str(part);
        empty_sep.push_str("|");
    }
    Ok(vec![Op::log(format!("{out};{empty_parts};{whole};{empty_sep}"))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "a\n|bé\n|c|;;éx|;|a|b|é|", "{source}");
}

#[test]
fn strict_trim_matches_char_is_whitespace_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let both = " \t\u{a0}éxé\u{2003}\n ".trim_matches(char::is_whitespace);
    let head = "é\u{a0}x ".trim_start_matches(char::is_whitespace);
    let tail = " é\u{a0}".trim_end_matches(char::is_whitespace);
    let empty = "".trim_matches(char::is_whitespace);
    let all = " \u{3000}\t".trim_matches(char::is_whitespace);
    Ok(vec![Op::log(format!("{both};{head};{tail};{empty};{all}"))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "éxé;é\u{a0}x ; é;;", "{source}");
}

#[test]
fn strict_trim_matches_contains_const_closure_execute() {
    let source = strict_source(
        r#"
const LUA_WS: [char; 6] = [' ', '\t', '\n', '\u{b}', '\u{c}', '\r'];
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let both = " \t\x0bex\u{b} ".trim_matches(|c: char| LUA_WS.contains(&c));
    let head = "\n\u{c}é ".trim_start_matches(|c: char| LUA_WS.contains(&c));
    let tail = " é\r\n".trim_end_matches(|c: char| LUA_WS.contains(&c));
    let empty = "".trim_matches(|c: char| LUA_WS.contains(&c));
    let all = " \t\n".trim_matches(|c: char| LUA_WS.contains(&c));
    Ok(vec![Op::log(format!("{both};{head};{tail};{empty};{all}"))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "ex;é ; é;;", "{source}");
}

#[test]
fn strict_trim_matches_contains_multibyte_const_execute() {
    let source = strict_source(
        r#"
const EDGE: [char; 3] = ['é', ' ', '\t'];
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let v = "ééxé ".trim_matches(|c: char| EDGE.contains(&c));
    let sliced = "ééxé ".trim_matches(|c: char| EDGE[..].contains(&c));
    Ok(vec![Op::log(format!("{v};{sliced}"))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "x;x", "{source}");
}

#[test]
fn strict_trim_matches_whitespace_and_newline_closure_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let head = " \t\u{a0}x\n y".trim_start_matches(|ch: char| ch.is_whitespace() && ch != '\n');
    let stopped = "\n\u{a0}x".trim_start_matches(|ch: char| ch.is_whitespace() && ch != '\n');
    let empty = "".trim_start_matches(|ch: char| ch.is_whitespace() && ch != '\n');
    let all = " \u{2003}".trim_start_matches(|ch: char| ch.is_whitespace() && ch != '\n');
    Ok(vec![Op::log(format!("{head};{stopped};{empty};{all}"))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "x\n y;\n\u{a0}x;;", "{source}");
}

#[test]
fn strict_trim_matches_equality_chain_closure_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let v = " \t\né12 \r\x0c".trim_matches(|c: char| c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\x0b' || c == '\x0c');
    let empty = "".trim_matches(|c: char| c == ' ');
    let all = "   ".trim_matches(|c: char| c == ' ');
    let long = "aaabzrr".trim_matches(|c: char| c == 'a' || c == 'b' || c == 'c' || c == 'd' || c == 'e' || c == 'f' || c == 'g' || c == 'h' || c == 'i' || c == 'j' || c == 'k' || c == 'l' || c == 'm' || c == 'n' || c == 'o' || c == 'p' || c == 'q' || c == 'r');
    Ok(vec![Op::log(format!("{v};{empty};{all};{long}"))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "é12;;;z", "{source}");
}

#[test]
fn strict_trim_matches_named_predicates_execute() {
    let source = strict_source(
        r#"
fn is_lua_space(character: char) -> bool {
    matches!(character, ' ' | '\t' | '\n' | '\u{000b}' | '\u{000c}' | '\r')
}
fn is_space(c: char) -> bool {
    c.is_ascii_whitespace()
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let named = " \téx\t ".trim_matches(is_lua_space);
    let named_closure = " \n\tx ".trim_start_matches(|character: char| is_lua_space(character) && character != '\n');
    let space_named = "  é  ".trim_matches(is_space);
    let space_or_punct = ",.;éx! ".trim_start_matches(|c: char| is_space(c) || matches!(c, ',' | ';' | ':' | '.' | '!' | '?'));
    let empty = "".trim_matches(is_lua_space);
    let all = " \t".trim_matches(is_space);
    Ok(vec![Op::log(format!("{named};{named_closure};{space_named};{space_or_punct};{empty};{all}"))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "éx;\n\tx ;é;éx! ;;", "{source}");
}

#[test]
fn strict_trim_matches_negated_named_call_execute() {
    let source = strict_source(
        r#"
fn email_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '%' | '+' | '-')
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let v = "!!a@bé!!".trim_matches(|c: char| !email_char(c) && c != '@');
    let empty = "".trim_matches(|c: char| !email_char(c) && c != '@');
    let all = "!!".trim_matches(|c: char| !email_char(c) && c != '@');
    Ok(vec![Op::log(format!("{v};{empty};{all}"))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "a@b;;", "{source}");
}

#[test]
fn strict_trim_matches_named_predicate_ignores_call_site_shadow() {
    let source = strict_source(
        r#"
const EDGE: [char; 2] = [' ', '\t'];
fn is_edge(c: char) -> bool {
    EDGE.contains(&c)
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let EDGE = "shadow";
    let v = " é ".trim_matches(is_edge);
    let digits = "121a212".trim_matches(|c: char| c.is_digit(10));
    Ok(vec![Op::log(format!("{v};{digits};{EDGE}"))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "é;a;shadow", "{source}");
}
