//! 拼音首字母匹配：「zgyh」匹配「中国银行」。多音字取全部读音的首字母（「行」既可 h 也可 x），
//! 不在字典里的字符（字母、数字）按自身匹配，大小写不敏感。

use pinyin::ToPinyinMulti;

/// 每个字符可能的首字母集合
fn initials(s: &str) -> Vec<Vec<char>> {
    s.chars()
        .map(|c| match c.to_pinyin_multi() {
            Some(multi) => {
                let mut v: Vec<char> = multi.into_iter().filter_map(|p| p.first_letter().chars().next()).collect();
                v.dedup();
                v
            }
            None => vec![c.to_ascii_lowercase()],
        })
        .filter(|v| v.iter().any(|c| !c.is_whitespace()))
        .collect()
}

/// 查询是否为拼音首字母（只含字母数字）且是名称首字母序列的连续子串
pub fn matches(name: &str, q: &str) -> bool {
    let q: Vec<char> = q.to_lowercase().chars().filter(|c| !c.is_whitespace()).collect();
    if q.len() < 2 || !q.iter().all(|c| c.is_ascii_alphanumeric()) {
        return false;
    }
    let seq = initials(name);
    seq.len() >= q.len() && (0..=seq.len() - q.len()).any(|i| q.iter().enumerate().all(|(j, c)| seq[i + j].contains(c)))
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn initials_with_heteronyms() {
        assert!(matches("中国银行", "zgyh"));
        assert!(matches("中国银行", "YH"));
        assert!(matches("招商银行", "zsyh"));
        assert!(matches("示例稳健1号", "wj1"));
        assert!(matches("交易机 D", "jyjd"));
        assert!(!matches("中国银行", "zgx2"));
        assert!(!matches("中国银行", "z"));
    }
}
