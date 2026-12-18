pub async fn from_initial_page(request: reqwest::RequestBuilder) -> String {
    let html = request
        .header("accept", "text/html")
        .send()
        .await
        .expect("initial browser request reaches Laravel")
        .error_for_status()
        .expect("initial browser request succeeds")
        .text()
        .await
        .expect("initial page is HTML");
    let script = html
        .split_once(r#"<script data-page="app" type="application/json">"#)
        .and_then(|(_, script)| script.split_once("</script>"))
        .expect("initial page embeds Inertia state")
        .0;
    let page: serde_json::Value = serde_json::from_str(script).expect("Inertia state is JSON");
    page["version"]
        .as_str()
        .expect("Inertia state contains its current asset version")
        .to_owned()
}
