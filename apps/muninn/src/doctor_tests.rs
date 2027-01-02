use super::*;

#[test]
fn reports_effective_vertex_dimensions_without_network_access() {
    let defaults = Cli::try_parse_from([
        "muninn",
        "--neo4j-password",
        "synthetic-test-password",
        "--embedding-provider",
        "vertex-ai",
        "doctor",
    ])
    .unwrap();
    assert_eq!(
        doctor_embedding_details(&defaults.embedding).unwrap(),
        ("gemini-embedding-001".to_owned(), 768)
    );

    let shorthand_dimensions = Cli::try_parse_from([
        "muninn",
        "--neo4j-password",
        "synthetic-test-password",
        "--embedding",
        "vertex_ai/text-embedding-005",
        "--embedding-dimensions",
        "256",
        "doctor",
    ])
    .unwrap();
    assert_eq!(
        doctor_embedding_details(&shorthand_dimensions.embedding).unwrap(),
        ("text-embedding-005".to_owned(), 256)
    );

    let provider_dimensions = Cli::try_parse_from([
        "muninn",
        "--neo4j-password",
        "synthetic-test-password",
        "--embedding-provider",
        "vertex-ai",
        "--embedding-model",
        "text-embedding-005",
        "--embedding-dimensions",
        "256",
        "doctor",
    ])
    .unwrap();
    assert_eq!(
        doctor_embedding_details(&provider_dimensions.embedding).unwrap(),
        ("text-embedding-005".to_owned(), 256)
    );

    let shorthand_output_dimensionality = Cli::try_parse_from([
        "muninn",
        "--neo4j-password",
        "synthetic-test-password",
        "--embedding",
        "vertex_ai/text-embedding-005",
        "--embedding-dimensions",
        "512",
        "--embedding-output-dimensionality",
        "256",
        "doctor",
    ])
    .unwrap();
    assert_eq!(
        doctor_embedding_details(&shorthand_output_dimensionality.embedding).unwrap(),
        ("text-embedding-005".to_owned(), 256)
    );
}
