//! Zero-allocation Japanese Romaji-to-Kana & Windows 11 App Alias Matcher (< 1 µs/call).
//!
//! Handles full-width ASCII, Katakana/Hiragana folding, prolonged sound mark (`ー`) elision
//! (so `"tami"` matches `"ターミナル"`), trailing-consonant incremental prefix matching
//! (so `"kur"` matches `"クローム"`), and localized Windows 11 system/popular app aliases.

const Q_CAP: usize = 128;
const T_CAP: usize = 512;

// Pre-normalized (lowercase ASCII / Hiragana, no 'ー'): (title_substring, space-separated aliases)
const ALIASES: &[(&str, &str)] = &[
    ("設定", "settei settings config"),
    ("settings", "settei せってい"),
    ("めも帳", "memo notepad"),
    ("notepad", "memo めも帳"),
    ("えくすぷろら", "ekusupurora explorer file"),
    ("explorer", "ekusupurora えくすぷろら"),
    ("たみなる", "taminaru terminal cmd pwsh"),
    ("terminal", "taminaru たみなる"),
    ("chrome", "kuromu kuroomu くろむ"),
    ("くろむ", "chrome browser"),
    ("edge", "ejji edji えっじ"),
    ("たすくまねじゃ", "tasukumaneja taskmgr"),
    ("電卓", "dentaku calc calculator"),
    ("ぺいんと", "peinto paint mspaint"),
    ("こんとろるぱねる", "kontororupaneru control conpane"),
    ("visual studio code", "vscode kodo こど"),
    ("切り取り領域", "sukusho snip sunippingu"),
    ("excel", "ekuseru えくせる"),
    ("word", "wado わど"),
    ("powerpoint", "pawapo ぱわぽ"),
    ("slack", "surakku すらっく"),
    ("discord", "disukodo でぃすこど"),
    ("spotify", "supotifai すぽてぃふぁい music ongaku"),
];

#[inline]
fn push_char(buf: &mut [u8], len: &mut usize, c: char) {
    let n = c.len_utf8();
    if *len + n <= buf.len() {
        *len += c.encode_utf8(&mut buf[*len..]).len();
    }
}

/// Single-pass Unicode normalization: full-width ASCII -> lowercase ASCII,
/// Katakana -> Hiragana, full-width space -> `' '`, prolonged sound mark `ー` elided.
pub fn normalize<'a>(s: &str, buf: &'a mut [u8]) -> &'a str {
    let mut len = 0;
    for c in s.chars() {
        let nc = match c as u32 {
            0x30FC => continue,
            0x3000 => ' ',
            0xFF01..=0xFF5E => char::from_u32(c as u32 - 0xFEE0)
                .unwrap_or(c)
                .to_ascii_lowercase(),
            0x30A1..=0x30F6 => char::from_u32(c as u32 - 0x60).unwrap_or(c),
            _ => c.to_ascii_lowercase(),
        };
        push_char(buf, &mut len, nc);
    }
    std::str::from_utf8(&buf[..len]).unwrap_or("")
}

#[inline]
fn vidx(b: u8) -> Option<usize> {
    match b {
        b'a' => Some(0),
        b'i' => Some(1),
        b'u' => Some(2),
        b'e' => Some(3),
        b'o' => Some(4),
        _ => None,
    }
}

#[inline]
fn row_kana(c: u8, v: usize) -> Option<char> {
    let row = match c {
        b'k' => "かきくけこ",
        b's' => "さしすせそ",
        b't' => "たちつてと",
        b'n' => "なにぬねの",
        b'h' => "はひふへほ",
        b'm' => "まみむめも",
        b'y' => "やいゆえよ",
        b'r' => "らりるれろ",
        b'w' => "わゐうゑを",
        b'g' => "がぎぐげご",
        b'z' => "ざじずぜぞ",
        b'd' => "だぢづでど",
        b'b' => "ばびぶべぼ",
        b'p' => "ぱぴぷぺぽ",
        b'f' => "ふふふふふ",
        b'j' => "じじじじじ",
        _ => return None,
    };
    row.chars().nth(v)
}

fn romaji_to_kana<'a, 'b>(q: &'a str, buf: &'b mut [u8]) -> (&'b str, &'a str) {
    let (b, mut i, mut len) = (q.as_bytes(), 0, 0);
    while i < b.len() {
        if let Some(v) = vidx(b[i]) {
            push_char(buf, &mut len, ['あ', 'い', 'う', 'え', 'お'][v]);
            i += 1;
            continue;
        }
        if b[i] == b'n' {
            if i + 1 >= b.len() {
                break;
            }
            if matches!(b[i + 1], b'n' | b'\'') {
                push_char(buf, &mut len, 'ん');
                i += 2;
                continue;
            }
            if vidx(b[i + 1]).is_none() && b[i + 1] != b'y' {
                push_char(buf, &mut len, 'ん');
                i += 1;
                continue;
            }
        }
        if i + 1 < b.len() && b[i] == b[i + 1] && b[i].is_ascii_alphabetic() {
            push_char(buf, &mut len, 'っ');
            i += 1;
            continue;
        }
        if i + 2 < b.len() {
            if let Some(v) = vidx(b[i + 2]) {
                let sm = ['ゃ', 'ぃ', 'ゅ', 'ぇ', 'ょ'][v];
                match (b[i], b[i + 1], v) {
                    (b's', b'h', 1) => {
                        push_char(buf, &mut len, 'し');
                        i += 3;
                        continue;
                    }
                    (b's', b'h', _) => {
                        push_char(buf, &mut len, 'し');
                        push_char(buf, &mut len, sm);
                        i += 3;
                        continue;
                    }
                    (b'c', b'h', 1) => {
                        push_char(buf, &mut len, 'ち');
                        i += 3;
                        continue;
                    }
                    (b'c', b'h', _) => {
                        push_char(buf, &mut len, 'ち');
                        push_char(buf, &mut len, sm);
                        i += 3;
                        continue;
                    }
                    (b't', b's', 2) => {
                        push_char(buf, &mut len, 'つ');
                        i += 3;
                        continue;
                    }
                    (c, b'y', 0 | 2 | 4) => {
                        if let Some(k) = row_kana(c, 1) {
                            push_char(buf, &mut len, k);
                            push_char(buf, &mut len, sm);
                            i += 3;
                            continue;
                        }
                    }
                    _ => {}
                }
            }
        }
        if i + 1 < b.len() {
            if let Some(v) = vidx(b[i + 1]) {
                if b[i] == b'j' && v != 1 {
                    push_char(buf, &mut len, 'じ');
                    push_char(buf, &mut len, ['ゃ', 'ぃ', 'ゅ', 'ぇ', 'ょ'][v]);
                    i += 2;
                    continue;
                }
                if b[i] == b'f' && v != 2 {
                    push_char(buf, &mut len, 'ふ');
                    push_char(buf, &mut len, ['ぁ', 'ぃ', 'ぅ', 'ぇ', 'ぉ'][v]);
                    i += 2;
                    continue;
                }
                if let Some(k) = row_kana(b[i], v) {
                    push_char(buf, &mut len, k);
                    i += 2;
                    continue;
                }
            }
        }
        break;
    }
    (std::str::from_utf8(&buf[..len]).unwrap_or(""), &q[i..])
}

fn kana_starts_with(c: char, rem: &str) -> bool {
    match rem {
        "" => true,
        "k" | "ky" => "かきくけこ".contains(c),
        "s" | "sh" | "sy" => "さしすせそ".contains(c),
        "t" | "ts" | "ty" => "たちつてと".contains(c),
        "c" | "ch" => c == 'ち',
        "f" => c == 'ふ',
        "n" | "ny" => "なにぬねのん".contains(c),
        "h" | "hy" => "はひふへほ".contains(c),
        "m" | "my" => "まみむめも".contains(c),
        "y" => "やゆよ".contains(c),
        "w" => "わを".contains(c),
        "r" | "ry" => "らりるれろ".contains(c),
        "g" | "gy" => "がぎぐげご".contains(c),
        "z" | "zy" => "ざじずぜぞ".contains(c),
        "j" => c == 'じ',
        "d" => "だぢづでど".contains(c),
        "b" | "by" => "ばびぶべぼ".contains(c),
        "p" | "py" => "ぱぴぷぺぽ".contains(c),
        _ => false,
    }
}

/// Returns `true` if `query` matches `title` or `app_name` via direct substring,
/// Japanese Romaji-to-Kana (with trailing consonant prefix matching), or Win11 app aliases.
pub fn matches_japanese_query(query: &str, title: &str, app_name: &str) -> bool {
    let q_trim = query.trim();
    if q_trim.is_empty() {
        return true;
    }
    matches_single(q_trim, title) || matches_single(q_trim, app_name)
}

fn matches_single(query: &str, target: &str) -> bool {
    let (mut qb, mut tb, mut kb) = ([0u8; Q_CAP], [0u8; T_CAP], [0u8; Q_CAP * 3]);
    let q = normalize(query, &mut qb);
    if q.is_empty() {
        return true;
    }
    let t = normalize(target, &mut tb);
    if t.contains(q) {
        return true;
    }
    if q.is_ascii() {
        let (kana, rem) = romaji_to_kana(q, &mut kb);
        if !kana.is_empty()
            && t.match_indices(kana).any(|(p, _)| {
                rem.is_empty()
                    || t[p + kana.len()..]
                        .chars()
                        .next()
                        .is_some_and(|c| kana_starts_with(c, rem))
            })
        {
            return true;
        }
        if kana.is_empty() && !rem.is_empty() && t.chars().any(|c| kana_starts_with(c, rem)) {
            return true;
        }
    }
    ALIASES
        .iter()
        .any(|&(key, list)| t.contains(key) && list.split(' ').any(|tok| tok.starts_with(q)))
}
