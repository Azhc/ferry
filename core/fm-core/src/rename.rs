//! 批量重命名：先算出预览，确认无误再交给操作队列执行。
//!
//! 规则只做纯字符串计算，不碰磁盘；冲突检测由调用方传入「目录里已有的名字」。

/// 一条重命名规则。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenameRule {
    /// 查找替换。`use_regex` 为真时 `find` 按正则处理。
    Replace {
        find: String,
        replacement: String,
        use_regex: bool,
        case_sensitive: bool,
    },
    /// 加序号。`start` 是起始编号，`padding` 是补零位数，
    /// `position` 决定序号加在名字前还是扩展名前。
    Sequence {
        start: u64,
        step: u64,
        padding: usize,
        separator: String,
        before_name: bool,
    },
    /// 改大小写。
    Case { upper: bool },
}

/// 预览里的一行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenamePreview {
    pub old_name: String,
    pub new_name: String,
    /// 冲突原因；为空表示这一条可以执行。
    pub problem: Option<String>,
}

impl RenamePreview {
    pub fn is_ok(&self) -> bool {
        self.problem.is_none()
    }
}

/// 把名字拆成「主干 + 扩展名」。隐藏文件（`.env`）整体算主干。
fn split_extension(name: &str) -> (&str, &str) {
    if name.starts_with('.') {
        // `.env`、`.gitignore` 没有扩展名；`.tar.gz` 只把最后一段当扩展名。
        match name.rfind('.') {
            Some(index) if index > 0 => (&name[..index], &name[index..]),
            _ => (name, ""),
        }
    } else {
        match name.rfind('.') {
            Some(index) if index > 0 => (&name[..index], &name[index..]),
            _ => (name, ""),
        }
    }
}

/// 按规则算出一个新名字（不含冲突检测）。
fn rename_one(name: &str, rule: &RenameRule, index: usize) -> String {
    match rule {
        RenameRule::Replace {
            find,
            replacement,
            use_regex,
            case_sensitive,
        } => {
            if find.is_empty() {
                return name.to_string();
            }
            if *use_regex {
                let pattern = if *case_sensitive {
                    find.clone()
                } else {
                    format!("(?i){find}")
                };
                match regex::Regex::new(&pattern) {
                    Ok(re) => re.replace_all(name, replacement.as_str()).into_owned(),
                    // 正则写错就原样返回，界面靠 problem 提示用户。
                    Err(_) => name.to_string(),
                }
            } else if *case_sensitive {
                name.replace(find.as_str(), replacement)
            } else {
                replace_ignore_case(name, find, replacement)
            }
        }
        RenameRule::Sequence {
            start,
            step,
            padding,
            separator,
            before_name,
        } => {
            let number = start + (index as u64) * step;
            let label = if *padding > 0 {
                format!("{number:0width$}", width = *padding)
            } else {
                number.to_string()
            };
            let (stem, ext) = split_extension(name);
            if *before_name {
                format!("{label}{separator}{stem}{ext}")
            } else {
                format!("{stem}{separator}{label}{ext}")
            }
        }
        RenameRule::Case { upper } => {
            if *upper {
                name.to_uppercase()
            } else {
                name.to_lowercase()
            }
        }
    }
}

/// 不区分大小写的字面量替换。
fn replace_ignore_case(haystack: &str, needle: &str, replacement: &str) -> String {
    let lower_hay = haystack.to_lowercase();
    let lower_needle = needle.to_lowercase();
    let mut out = String::with_capacity(haystack.len());
    let mut cursor = 0usize;
    while let Some(found) = lower_hay[cursor..].find(&lower_needle) {
        let start = cursor + found;
        out.push_str(&haystack[cursor..start]);
        out.push_str(replacement);
        cursor = start + needle.len();
        if cursor > haystack.len() {
            break;
        }
    }
    out.push_str(&haystack[cursor..]);
    out
}

/// 生成预览。
///
/// `existing` 是目标目录里已有的名字，用来判重名。
pub fn preview_rename(
    names: &[String],
    rule: &RenameRule,
    existing: &[String],
) -> Vec<RenamePreview> {
    // 正则写错时每一条都标红，避免用户按了「执行」才发现。
    let regex_error: Option<String> = match rule {
        RenameRule::Replace {
            find,
            use_regex: true,
            case_sensitive,
            ..
        } => {
            let pattern = if *case_sensitive {
                find.clone()
            } else {
                format!("(?i){find}")
            };
            regex::Regex::new(&pattern)
                .err()
                .map(|err| format!("正则表达式无效：{err}"))
        }
        _ => None,
    };

    let mut out: Vec<RenamePreview> = Vec::with_capacity(names.len());
    let mut taken: std::collections::HashSet<String> = existing.iter().cloned().collect();
    // 被重命名的旧名字不算冲突（它们本来就在目录里）。
    for name in names {
        taken.remove(name);
    }

    for (index, name) in names.iter().enumerate() {
        let new_name = rename_one(name, rule, index);
        let problem = if let Some(message) = &regex_error {
            Some(message.clone())
        } else if new_name.trim().is_empty() {
            Some("名字不能为空".to_string())
        } else if new_name.contains('/') {
            Some("名字里不能有 /".to_string())
        } else if new_name.contains(':') {
            Some("名字里不能有 :".to_string())
        } else if new_name == *name {
            None
        } else if taken.contains(&new_name) {
            Some("目标文件夹里已经有这个名字".to_string())
        } else {
            None
        };
        if problem.is_none() && new_name != *name {
            taken.insert(new_name.clone());
        }
        out.push(RenamePreview {
            old_name: name.clone(),
            new_name,
            problem,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn replace_literal() {
        let rule = RenameRule::Replace {
            find: "IMG".to_string(),
            replacement: "照片".to_string(),
            use_regex: false,
            case_sensitive: true,
        };
        let preview = preview_rename(&names(&["IMG_001.jpg"]), &rule, &[]);
        assert_eq!(preview[0].new_name, "照片_001.jpg");
        assert!(preview[0].is_ok());
    }

    #[test]
    fn replace_ignores_case() {
        let rule = RenameRule::Replace {
            find: "img".to_string(),
            replacement: "X".to_string(),
            use_regex: false,
            case_sensitive: false,
        };
        let preview = preview_rename(&names(&["IMG_1.jpg", "Img_2.jpg"]), &rule, &[]);
        assert_eq!(preview[0].new_name, "X_1.jpg");
        assert_eq!(preview[1].new_name, "X_2.jpg");
    }

    #[test]
    fn sequence_keeps_extension() {
        let rule = RenameRule::Sequence {
            start: 1,
            step: 1,
            padding: 3,
            separator: "_".to_string(),
            before_name: false,
        };
        let preview = preview_rename(&names(&["a.png", "b.png"]), &rule, &[]);
        assert_eq!(preview[0].new_name, "a_001.png");
        assert_eq!(preview[1].new_name, "b_002.png");
    }

    #[test]
    fn sequence_before_name_and_step() {
        let rule = RenameRule::Sequence {
            start: 10,
            step: 10,
            padding: 0,
            separator: " ".to_string(),
            before_name: true,
        };
        let preview = preview_rename(&names(&["report.pdf", "notes.txt"]), &rule, &[]);
        assert_eq!(preview[0].new_name, "10 report.pdf");
        assert_eq!(preview[1].new_name, "20 notes.txt");
    }

    #[test]
    fn case_change() {
        let upper = RenameRule::Case { upper: true };
        assert_eq!(
            preview_rename(&names(&["abc.txt"]), &upper, &[])[0].new_name,
            "ABC.TXT"
        );
        let lower = RenameRule::Case { upper: false };
        assert_eq!(
            preview_rename(&names(&["ABC.TXT"]), &lower, &[])[0].new_name,
            "abc.txt"
        );
    }

    #[test]
    fn duplicate_target_is_flagged() {
        let rule = RenameRule::Case { upper: false };
        let preview = preview_rename(&names(&["A.TXT", "A.txt"]), &rule, &[]);
        // 两个都改成 a.txt：第二个应报冲突。
        assert!(preview[0].is_ok());
        assert!(preview[1].problem.is_some());
    }

    #[test]
    fn existing_file_is_flagged() {
        let rule = RenameRule::Replace {
            find: "b".to_string(),
            replacement: "c".to_string(),
            use_regex: false,
            case_sensitive: true,
        };
        let preview = preview_rename(&names(&["b.txt"]), &rule, &names(&["c.txt"]));
        assert!(preview[0].problem.is_some());
    }

    #[test]
    fn bad_characters_are_flagged() {
        let rule = RenameRule::Replace {
            find: "x".to_string(),
            replacement: "/".to_string(),
            use_regex: false,
            case_sensitive: true,
        };
        let preview = preview_rename(&names(&["x.txt"]), &rule, &[]);
        assert!(preview[0].problem.as_deref().unwrap().contains('/'));
    }

    #[test]
    fn unchanged_name_has_no_problem() {
        let rule = RenameRule::Replace {
            find: "zzz".to_string(),
            replacement: "y".to_string(),
            use_regex: false,
            case_sensitive: true,
        };
        let preview = preview_rename(&names(&["a.txt"]), &rule, &[]);
        assert_eq!(preview[0].new_name, "a.txt");
        assert!(preview[0].is_ok());
    }

    #[test]
    fn regex_replace_with_groups() {
        let rule = RenameRule::Replace {
            find: r"IMG_(\d+)".to_string(),
            replacement: "照片_$1".to_string(),
            use_regex: true,
            case_sensitive: true,
        };
        let preview = preview_rename(&names(&["IMG_042.jpg"]), &rule, &[]);
        assert_eq!(preview[0].new_name, "照片_042.jpg");
    }

    #[test]
    fn regex_can_be_case_insensitive() {
        let rule = RenameRule::Replace {
            find: "img".to_string(),
            replacement: "X".to_string(),
            use_regex: true,
            case_sensitive: false,
        };
        let preview = preview_rename(&names(&["IMG_1.jpg"]), &rule, &[]);
        assert_eq!(preview[0].new_name, "X_1.jpg");
    }

    #[test]
    fn invalid_regex_flags_every_row() {
        let rule = RenameRule::Replace {
            find: "([".to_string(),
            replacement: "x".to_string(),
            use_regex: true,
            case_sensitive: true,
        };
        let preview = preview_rename(&names(&["a.txt", "b.txt"]), &rule, &[]);
        assert!(preview.iter().all(|row| row.problem.is_some()));
        assert!(preview[0].problem.as_deref().unwrap().contains("正则"));
    }

    #[test]
    fn hidden_file_keeps_whole_name() {
        let rule = RenameRule::Sequence {
            start: 1,
            step: 1,
            padding: 2,
            separator: "-".to_string(),
            before_name: false,
        };
        let preview = preview_rename(&names(&[".env"]), &rule, &[]);
        assert_eq!(preview[0].new_name, ".env-01");
    }
}
