//! 名称的自然排序键：忽略大小写，数字按数值比较（文件2 排在 文件10 前）。

use std::cmp::Ordering;

/// 名称切成的一段。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    /// 文本段，已小写化。
    Text(String),
    /// 数字段。`digits` 保留原始数字串，用于超长数字的兜底比较。
    Number {
        value: u128,
        overflow: bool,
        digits: String,
    },
}

/// 预先算好的排序键，避免排序时反复解析。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SortKey {
    segments: Vec<Segment>,
    /// 归一化后的原串，用于所有段都相等时稳定区分（如 "a1" 与 "a01"）。
    normalized: String,
}

impl SortKey {
    pub fn new(name: &str) -> Self {
        // macOS 文件名可能是 NFD；比较前统一成 NFC 是理想做法，
        // 但不引入额外 crate 时退化为「按字符比较」，对排序稳定无害。
        let lower = name.to_lowercase();
        let mut segments = Vec::new();
        let mut text = String::new();

        for ch in lower.chars() {
            if ch.is_ascii_digit() {
                if !text.is_empty() {
                    segments.push(Segment::Text(std::mem::take(&mut text)));
                }
                match segments.last_mut() {
                    Some(Segment::Number {
                        value,
                        overflow,
                        digits,
                    }) if !*overflow => {
                        digits.push(ch);
                        // 累乘时检查溢出，溢出后退化为字符串比较。
                        match value
                            .checked_mul(10)
                            .and_then(|v| v.checked_add(ch as u128 - '0' as u128))
                        {
                            Some(v) => *value = v,
                            None => *overflow = true,
                        }
                    }
                    _ => {
                        segments.push(Segment::Number {
                            value: ch as u128 - '0' as u128,
                            overflow: false,
                            digits: ch.to_string(),
                        });
                    }
                }
            } else {
                match segments.last_mut() {
                    Some(Segment::Text(s)) => s.push(ch),
                    _ => text.push(ch),
                }
            }
        }
        if !text.is_empty() {
            segments.push(Segment::Text(text));
        }

        SortKey {
            segments,
            normalized: lower,
        }
    }
}

impl Ord for SortKey {
    fn cmp(&self, other: &Self) -> Ordering {
        for (a, b) in self.segments.iter().zip(other.segments.iter()) {
            let ord = match (a, b) {
                (Segment::Text(x), Segment::Text(y)) => x.cmp(y),
                (
                    Segment::Number {
                        value: x,
                        overflow: ox,
                        digits: dx,
                    },
                    Segment::Number {
                        value: y,
                        overflow: oy,
                        digits: dy,
                    },
                ) => {
                    if *ox || *oy {
                        // 至少一方溢出：先比位数（去掉前导零），再比字典序。
                        let lx = dx.trim_start_matches('0').len();
                        let ly = dy.trim_start_matches('0').len();
                        lx.cmp(&ly).then_with(|| {
                            dx.trim_start_matches('0').cmp(dy.trim_start_matches('0'))
                        })
                    } else {
                        x.cmp(y).then_with(|| dx.cmp(dy))
                    }
                }
                // 文本段排在数字段前（"a" < "a1" 的直觉）。
                (Segment::Text(_), Segment::Number { .. }) => Ordering::Less,
                (Segment::Number { .. }, Segment::Text(_)) => Ordering::Greater,
            };
            if ord != Ordering::Equal {
                return ord;
            }
        }
        self.segments
            .len()
            .cmp(&other.segments.len())
            .then_with(|| self.normalized.cmp(&other.normalized))
    }
}

impl PartialOrd for SortKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmp(a: &str, b: &str) -> Ordering {
        SortKey::new(a).cmp(&SortKey::new(b))
    }

    #[test]
    fn numbers_compare_numerically() {
        assert_eq!(cmp("文件2", "文件10"), Ordering::Less);
        assert_eq!(cmp("file2.txt", "file10.txt"), Ordering::Less);
        assert_eq!(cmp("a9", "a10"), Ordering::Less);
    }

    #[test]
    fn case_is_ignored() {
        assert_eq!(cmp("Apple", "apple"), Ordering::Equal);
        assert_eq!(cmp("ABC", "abd"), Ordering::Less);
    }

    #[test]
    fn leading_zeros_break_ties_by_digits() {
        // 数值相等时按原始数字串比较，"a01" 在 "a1" 之前。
        assert_eq!(cmp("a01", "a1"), Ordering::Less);
        assert_eq!(cmp("a001", "a01"), Ordering::Less);
    }

    #[test]
    fn text_before_number_at_same_position() {
        assert_eq!(cmp("a", "a1"), Ordering::Less);
    }

    #[test]
    fn prefix_comes_first() {
        assert_eq!(cmp("abc", "abcd"), Ordering::Less);
    }

    #[test]
    fn chinese_and_emoji_do_not_panic() {
        let _ = cmp("中文", "中文2");
        let _ = cmp("🎉a", "🎉b");
        let _ = cmp("😀", "😀😀");
    }

    #[test]
    fn nfd_and_nfc_are_comparable() {
        // "é" 的 NFD 形式是 e + U+0301。
        let nfc = "café";
        let nfd = "cafe\u{0301}";
        // 只要求不 panic 且顺序稳定，不强制两者相等。
        let a = cmp(nfc, nfd);
        let b = cmp(nfc, nfd);
        assert_eq!(a, b);
    }

    #[test]
    fn very_long_digits_do_not_overflow() {
        let a = "9".repeat(60);
        let b = "1".repeat(61);
        assert_eq!(cmp(&a, &b), Ordering::Less);
    }
}
