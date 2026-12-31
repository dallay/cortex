//! RapidFuzz scorer parity.
//!
//! Every vector below was produced by `rapidfuzz` 3.14.1 (`fuzz.<scorer>`,
//! no processor), the scorer library agent-memory 0.9.0 calls. Scores are on
//! RapidFuzz's 0-100 scale, divided by 100 here.

use muninn_application::fuzzy::{
    partial_ratio, qratio, ratio, token_set_ratio, token_sort_ratio, wratio, Scorer,
};

const EPSILON: f64 = 1e-9;

type NamedScorer = (&'static str, fn(&str, &str) -> f64);

/// `(left, right, [ratio, partial_ratio, token_sort_ratio, token_set_ratio, WRatio, QRatio])`.
const VECTORS: &[(&str, &str, [f64; 6])] = &[
    (
        "freight out of the rotterdam depot is handled by northwind.",
        "northwind logistics ships freight out of the rotterdam depot.",
        [
            58.333_333_333_333_33,
            74.468_085_106_382_99,
            80.0,
            80.0,
            76.0,
            58.333_333_333_333_33,
        ],
    ),
    (
        "northwind",
        "northwind logistics",
        [
            64.285_714_285_714_28,
            100.0,
            64.285_714_285_714_28,
            100.0,
            90.0,
            64.285_714_285_714_28,
        ],
    ),
    (
        "acme",
        "acme corporation",
        [40.0, 100.0, 40.0, 100.0, 90.0, 40.0],
    ),
    (
        "apple",
        "apple bank",
        [
            66.666_666_666_666_67,
            100.0,
            66.666_666_666_666_67,
            100.0,
            90.0,
            66.666_666_666_666_67,
        ],
    ),
    (
        "kansas",
        "kansas city",
        [
            70.588_235_294_117_64_f64,
            100.0,
            70.588_235_294_117_64_f64,
            100.0,
            90.0,
            70.588_235_294_117_64_f64,
        ],
    ),
    (
        "new york university",
        "new york",
        [
            59.259_259_259_259_25,
            100.0,
            59.259_259_259_259_25,
            100.0,
            90.0,
            59.259_259_259_259_25,
        ],
    ),
    (
        "ada lovelace",
        "lovelace ada",
        [
            66.666_666_666_666_67,
            80.0,
            100.0,
            100.0,
            95.0,
            66.666_666_666_666_67,
        ],
    ),
    (
        "isabel turner",
        "turner",
        [
            63.157_894_736_842_1,
            100.0,
            63.157_894_736_842_1,
            100.0,
            90.0,
            63.157_894_736_842_1,
        ],
    ),
    (
        "john smith",
        "jon smyth",
        [
            84.210_526_315_789_47,
            77.777_777_777_777_79,
            84.210_526_315_789_47,
            84.210_526_315_789_48,
            84.210_526_315_789_47,
            84.210_526_315_789_47,
        ],
    ),
    (
        "n600",
        "n610",
        [75.0, 85.714_285_714_285_72, 75.0, 75.0, 75.0, 75.0],
    ),
    (
        "acme",
        "globex",
        [20.0, 33.333_333_333_333_336, 20.0, 20.0, 30.0, 20.0],
    ),
    (
        "this is a test",
        "this is a test!",
        [
            96.551_724_137_931_03,
            100.0,
            96.551_724_137_931_03,
            96.551_724_137_931_03,
            96.551_724_137_931_03,
            96.551_724_137_931_03,
        ],
    ),
    (
        "fuzzy wuzzy was a bear",
        "wuzzy fuzzy was a bear",
        [
            90.909_090_909_090_9,
            93.023_255_813_953_48,
            100.0,
            100.0,
            95.0,
            90.909_090_909_090_9,
        ],
    ),
    (
        "a certain string",
        "cetain",
        [
            54.545_454_545_454_54,
            83.333_333_333_333_34,
            54.545_454_545_454_54,
            54.545_454_545_454_55,
            75.0,
            54.545_454_545_454_54,
        ],
    ),
    (
        "dana",
        "dana whitfield",
        [
            44.444_444_444_444_44,
            100.0,
            44.444_444_444_444_44,
            100.0,
            90.0,
            44.444_444_444_444_44,
        ],
    ),
    (
        "n600",
        "n600x",
        [
            88.888_888_888_888_89,
            100.0,
            88.888_888_888_888_89,
            88.888_888_888_888_89,
            88.888_888_888_888_89,
            88.888_888_888_888_89,
        ],
    ),
    (
        "northwind",
        "northwindx",
        [
            94.736_842_105_263_16,
            100.0,
            94.736_842_105_263_16,
            94.736_842_105_263_15,
            94.736_842_105_263_16,
            94.736_842_105_263_16,
        ],
    ),
    (
        "ada",
        "alexander ross",
        [
            23.529_411_764_705_888,
            66.666_666_666_666_67,
            23.529_411_764_705_888,
            23.529_411_764_705_884,
            60.0,
            23.529_411_764_705_888,
        ],
    ),
    (
        "international business machines",
        "ibm",
        [
            17.647_058_823_529_417,
            50.0,
            11.764_705_882_352_944,
            11.764_705_882_352_942,
            30.0,
            17.647_058_823_529_417,
        ],
    ),
    (
        "abcd",
        "bcda",
        [75.0, 85.714_285_714_285_72, 75.0, 75.0, 75.0, 75.0],
    ),
    (
        "José Martínez",
        "jose martinez",
        [
            69.230_769_230_769_23,
            72.0,
            69.230_769_230_769_23,
            69.230_769_230_769_23,
            69.230_769_230_769_23,
            69.230_769_230_769_23,
        ],
    ),
    ("", "", [100.0, 100.0, 100.0, 0.0, 0.0, 0.0]),
    ("a", "", [0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
    (
        "ab",
        "ba",
        [50.0, 66.666_666_666_666_67, 50.0, 50.0, 50.0, 50.0],
    ),
    (
        "hello world",
        "world",
        [62.5, 100.0, 62.5, 100.0, 90.0, 62.5],
    ),
    (
        "the quick brown fox jumps over the lazy dog",
        "quick fox",
        [
            34.615_384_615_384_61,
            77.777_777_777_777_79,
            34.615_384_615_384_61,
            100.0,
            85.5,
            34.615_384_615_384_61,
        ],
    ),
    ("aaaa", "a", [40.0, 100.0, 40.0, 40.0, 90.0, 40.0]),
];

fn assert_close(scorer: &str, left: &str, right: &str, expected: f64, actual: f64) {
    assert!(
        (expected / 100.0 - actual).abs() < EPSILON,
        "{scorer}({left:?}, {right:?}) = {actual}, RapidFuzz says {}",
        expected / 100.0
    );
}

#[test]
fn every_scorer_matches_rapidfuzz_vectors() {
    for (left, right, expected) in VECTORS {
        let scorers: [NamedScorer; 6] = [
            ("ratio", ratio),
            ("partial_ratio", partial_ratio),
            ("token_sort_ratio", token_sort_ratio),
            ("token_set_ratio", token_set_ratio),
            ("WRatio", wratio),
            ("QRatio", qratio),
        ];
        for ((name, scorer), want) in scorers.iter().zip(expected) {
            assert_close(name, left, right, *want, scorer(left, right));
        }
    }
}

#[test]
fn scorers_are_symmetric_on_the_vectors() {
    for (left, right, _) in VECTORS {
        for scorer in [
            ratio,
            partial_ratio,
            token_sort_ratio,
            token_set_ratio,
            wratio,
            qratio,
        ] {
            assert!((scorer(left, right) - scorer(right, left)).abs() < EPSILON);
        }
    }
}

#[test]
fn word_order_and_containment_spec_scenario() {
    assert_eq!(token_sort_ratio("Lovelace Ada", "Ada Lovelace"), 1.0);
    assert!(wratio("northwind", "northwind logistics") >= 0.85);
}

#[test]
fn scores_stay_in_the_unit_interval() {
    for (left, right, _) in VECTORS {
        for scorer in [
            ratio,
            partial_ratio,
            token_sort_ratio,
            token_set_ratio,
            wratio,
            qratio,
        ] {
            let score = scorer(left, right);
            assert!((0.0..=1.0).contains(&score), "{score} out of range");
        }
    }
}

#[test]
fn scorer_names_resolve_like_upstream_and_unknown_falls_back() {
    assert_eq!(Scorer::from_name("ratio"), Scorer::Ratio);
    assert_eq!(Scorer::from_name("partial_ratio"), Scorer::PartialRatio);
    assert_eq!(
        Scorer::from_name("token_sort_ratio"),
        Scorer::TokenSortRatio
    );
    assert_eq!(Scorer::from_name("token_set_ratio"), Scorer::TokenSetRatio);
    assert_eq!(Scorer::from_name("WRatio"), Scorer::WRatio);
    assert_eq!(Scorer::from_name("QRatio"), Scorer::QRatio);
    // Upstream: `scorers.get(name, fuzz.token_sort_ratio)`, case-sensitive.
    assert_eq!(Scorer::from_name("wratio"), Scorer::TokenSortRatio);
    assert_eq!(Scorer::from_name("levenshtein"), Scorer::TokenSortRatio);
    assert_eq!(Scorer::default(), Scorer::TokenSortRatio);
    assert!((Scorer::WRatio.score("northwind", "northwind logistics") - 0.9).abs() < EPSILON);
}

#[test]
fn long_needles_are_scored_optimally() {
    // Needles over 64 characters take RapidFuzz's block-alignment path; the
    // exhaustive window search here never scores below it.
    let needle = "a".repeat(70);
    let haystack = format!("{}{}", "b".repeat(30), "a".repeat(70));
    assert_eq!(partial_ratio(&needle, &haystack), 1.0);
}
