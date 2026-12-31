//! RapidFuzz-compatible string scorers (agent-memory 0.9.0 calls
//! `rapidfuzz.fuzz`).
//!
//! Every scorer is the indel (LCS) normalized similarity composed the way
//! RapidFuzz 3.x composes it, with no processor: callers normalize their own
//! input, exactly as upstream does. Scores are returned in `[0, 1]`; they are
//! computed on RapidFuzz's 0-100 scale and divided at the end so threshold
//! boundaries (a whole-token prefix pair at exactly 0.90) land on the same
//! double as upstream's `score / 100`.
//!
//! One documented divergence: for needles longer than 64 characters RapidFuzz's
//! `partial_ratio` only tries alignments anchored on matching blocks, while the
//! window search here is exhaustive. It therefore never scores below RapidFuzz,
//! and agrees on every name-length input.

/// RapidFuzz `WRatio` scale for token scorers.
const UNBASE_SCALE: f64 = 0.95;
/// RapidFuzz `WRatio` scale for partial scorers at moderate length ratios.
const PARTIAL_SCALE: f64 = 0.9;
/// RapidFuzz `WRatio` scale for partial scorers beyond the long length ratio.
const LONG_PARTIAL_SCALE: f64 = 0.6;
/// Below this length ratio `WRatio` compares whole strings.
const WRATIO_LENGTH_RATIO_FLOOR: f64 = 1.5;
/// Above this length ratio `WRatio` uses the long partial scale.
const WRATIO_LENGTH_RATIO_CEILING: f64 = 8.0;

/// One of the scorers upstream's `FuzzyMatchResolver` accepts by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scorer {
    Ratio,
    PartialRatio,
    #[default]
    TokenSortRatio,
    TokenSetRatio,
    WRatio,
    QRatio,
}

impl Scorer {
    /// Upstream's `scorers.get(name, fuzz.token_sort_ratio)`: names are
    /// case-sensitive and anything unknown falls back to `token_sort_ratio`.
    pub fn from_name(name: &str) -> Self {
        match name {
            "ratio" => Self::Ratio,
            "partial_ratio" => Self::PartialRatio,
            "token_set_ratio" => Self::TokenSetRatio,
            "WRatio" => Self::WRatio,
            "QRatio" => Self::QRatio,
            _ => Self::TokenSortRatio,
        }
    }

    /// Score two strings in `[0, 1]`.
    pub fn score(self, left: &str, right: &str) -> f64 {
        match self {
            Self::Ratio => ratio(left, right),
            Self::PartialRatio => partial_ratio(left, right),
            Self::TokenSortRatio => token_sort_ratio(left, right),
            Self::TokenSetRatio => token_set_ratio(left, right),
            Self::WRatio => wratio(left, right),
            Self::QRatio => qratio(left, right),
        }
    }
}

/// `fuzz.ratio`: normalized indel similarity. Two empty strings score 1.0.
pub fn ratio(left: &str, right: &str) -> f64 {
    ratio100(&chars(left), &chars(right)) / 100.0
}

/// `fuzz.partial_ratio`: the best `ratio` of the shorter string against any
/// alignment inside the longer one.
pub fn partial_ratio(left: &str, right: &str) -> f64 {
    partial_ratio100(&chars(left), &chars(right)) / 100.0
}

/// `fuzz.token_sort_ratio`: `ratio` over the whitespace tokens, sorted.
pub fn token_sort_ratio(left: &str, right: &str) -> f64 {
    token_sort_ratio100(left, right) / 100.0
}

/// `fuzz.token_set_ratio`: shared tokens compared against each side's
/// leftovers. Either side without tokens scores 0.
pub fn token_set_ratio(left: &str, right: &str) -> f64 {
    token_set_ratio100(left, right) / 100.0
}

/// `fuzz.WRatio`: RapidFuzz's weighted cascade of the other scorers.
pub fn wratio(left: &str, right: &str) -> f64 {
    wratio100(left, right) / 100.0
}

/// `fuzz.QRatio`: `ratio`, except an empty side scores 0.
pub fn qratio(left: &str, right: &str) -> f64 {
    if left.is_empty() || right.is_empty() {
        return 0.0;
    }
    ratio(left, right)
}

fn chars(text: &str) -> Vec<char> {
    text.chars().collect()
}

/// Longest common subsequence length, in linear space.
fn lcs_len(left: &[char], right: &[char]) -> usize {
    let mut row = vec![0_usize; right.len() + 1];
    for a in left {
        let mut diagonal = 0;
        for (index, b) in right.iter().enumerate() {
            let previous = row[index + 1];
            row[index + 1] = if a == b {
                diagonal + 1
            } else {
                row[index + 1].max(row[index])
            };
            diagonal = previous;
        }
    }
    row[right.len()]
}

/// `Indel.normalized_similarity`: `1 - (len1 + len2 - 2·LCS) / (len1 + len2)`,
/// and 1.0 for two empty sequences.
#[allow(clippy::cast_precision_loss)]
fn indel_normalized_similarity(left: &[char], right: &[char]) -> f64 {
    let lensum = left.len() + right.len();
    if lensum == 0 {
        return 1.0;
    }
    let distance = lensum - 2 * lcs_len(left, right);
    1.0 - distance as f64 / lensum as f64
}

fn ratio100(left: &[char], right: &[char]) -> f64 {
    indel_normalized_similarity(left, right) * 100.0
}

/// `_norm_distance`: a distance over `lensum` as a 0-100 similarity.
#[allow(clippy::cast_precision_loss)]
fn norm_distance100(distance: usize, lensum: usize) -> f64 {
    if lensum == 0 {
        return 100.0;
    }
    100.0 - 100.0 * distance as f64 / lensum as f64
}

fn partial_ratio100(left: &[char], right: &[char]) -> f64 {
    if left.is_empty() && right.is_empty() {
        return 100.0;
    }
    let (shorter, longer) = if left.len() <= right.len() {
        (left, right)
    } else {
        (right, left)
    };
    let mut score = partial_ratio_impl(shorter, longer);
    if score < 1.0 && left.len() == right.len() {
        score = score.max(partial_ratio_impl(longer, shorter));
    }
    score * 100.0
}

/// RapidFuzz's short-needle `partial_ratio`, in `[0, 1]`. Assumes
/// `needle.len() <= haystack.len()`. Windows that cannot improve the score
/// (their boundary character is absent from the needle) are skipped, as
/// RapidFuzz does.
fn partial_ratio_impl(needle: &[char], haystack: &[char]) -> f64 {
    let len1 = needle.len();
    let len2 = haystack.len();
    if len1 == 0 {
        return 0.0;
    }
    let in_needle = |ch: &char| needle.contains(ch);
    let mut best = 0.0_f64;
    let mut consider = |window: &[char]| -> bool {
        let score = indel_normalized_similarity(needle, window);
        if score > best {
            best = score;
        }
        best >= 1.0
    };
    for end in 1..len1 {
        if in_needle(&haystack[end - 1]) && consider(&haystack[..end]) {
            return 1.0;
        }
    }
    for start in 0..len2 - len1 {
        if in_needle(&haystack[start + len1 - 1]) && consider(&haystack[start..start + len1]) {
            return 1.0;
        }
    }
    for start in len2 - len1..len2 {
        if in_needle(&haystack[start]) && consider(&haystack[start..]) {
            return 1.0;
        }
    }
    best
}

fn sorted_tokens(text: &str) -> String {
    let mut tokens: Vec<&str> = text.split_whitespace().collect();
    tokens.sort_unstable();
    tokens.join(" ")
}

fn token_sort_ratio100(left: &str, right: &str) -> f64 {
    ratio100(&chars(&sorted_tokens(left)), &chars(&sorted_tokens(right)))
}

fn token_set_ratio100(left: &str, right: &str) -> f64 {
    use std::collections::BTreeSet;
    let tokens_a: BTreeSet<&str> = left.split_whitespace().collect();
    let tokens_b: BTreeSet<&str> = right.split_whitespace().collect();
    if tokens_a.is_empty() || tokens_b.is_empty() {
        return 0.0;
    }
    let intersect: Vec<&str> = tokens_a.intersection(&tokens_b).copied().collect();
    let diff_ab: Vec<&str> = tokens_a.difference(&tokens_b).copied().collect();
    let diff_ba: Vec<&str> = tokens_b.difference(&tokens_a).copied().collect();
    if !intersect.is_empty() && (diff_ab.is_empty() || diff_ba.is_empty()) {
        return 100.0;
    }
    let diff_ab_joined = chars(&diff_ab.join(" "));
    let diff_ba_joined = chars(&diff_ba.join(" "));
    let ab_len = diff_ab_joined.len();
    let ba_len = diff_ba_joined.len();
    let sect_len = intersect.join(" ").chars().count();
    let separator = usize::from(sect_len != 0);
    let sect_ab_len = sect_len + separator + ab_len;
    let sect_ba_len = sect_len + separator + ba_len;

    let lensum = diff_ab_joined.len() + diff_ba_joined.len();
    let distance = lensum - 2 * lcs_len(&diff_ab_joined, &diff_ba_joined);
    let result = norm_distance100(distance, sect_ab_len + sect_ba_len);
    if sect_len == 0 {
        return result;
    }
    let sect_ab_ratio = norm_distance100(separator + ab_len, sect_len + sect_ab_len);
    let sect_ba_ratio = norm_distance100(separator + ba_len, sect_len + sect_ba_len);
    result.max(sect_ab_ratio).max(sect_ba_ratio)
}

fn token_ratio100(left: &str, right: &str) -> f64 {
    token_set_ratio100(left, right).max(token_sort_ratio100(left, right))
}

fn partial_token_ratio100(left: &str, right: &str) -> f64 {
    use std::collections::BTreeSet;
    let split_a: Vec<&str> = left.split_whitespace().collect();
    let split_b: Vec<&str> = right.split_whitespace().collect();
    let tokens_a: BTreeSet<&str> = split_a.iter().copied().collect();
    let tokens_b: BTreeSet<&str> = split_b.iter().copied().collect();
    if tokens_a.intersection(&tokens_b).next().is_some() {
        return 100.0;
    }
    let diff_ab: Vec<&str> = tokens_a.difference(&tokens_b).copied().collect();
    let diff_ba: Vec<&str> = tokens_b.difference(&tokens_a).copied().collect();
    let result = partial_ratio100(&chars(&sorted_tokens(left)), &chars(&sorted_tokens(right)));
    if split_a.len() == diff_ab.len() && split_b.len() == diff_ba.len() {
        return result;
    }
    result.max(partial_ratio100(
        &chars(&diff_ab.join(" ")),
        &chars(&diff_ba.join(" ")),
    ))
}

#[allow(clippy::cast_precision_loss)]
fn wratio100(left: &str, right: &str) -> f64 {
    if left.is_empty() || right.is_empty() {
        return 0.0;
    }
    let left_chars = chars(left);
    let right_chars = chars(right);
    let (len1, len2) = (left_chars.len() as f64, right_chars.len() as f64);
    let len_ratio = if len1 > len2 {
        len1 / len2
    } else {
        len2 / len1
    };
    let end_ratio = ratio100(&left_chars, &right_chars);
    if len_ratio < WRATIO_LENGTH_RATIO_FLOOR {
        return end_ratio.max(token_ratio100(left, right) * UNBASE_SCALE);
    }
    let partial_scale = if len_ratio <= WRATIO_LENGTH_RATIO_CEILING {
        PARTIAL_SCALE
    } else {
        LONG_PARTIAL_SCALE
    };
    let end_ratio = end_ratio.max(partial_ratio100(&left_chars, &right_chars) * partial_scale);
    end_ratio.max(partial_token_ratio100(left, right) * UNBASE_SCALE * partial_scale)
}
