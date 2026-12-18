pub use oauth_callback_page::{render, CallbackOutcome, Locale};

#[cfg(test)]
use http::{header::ACCEPT_LANGUAGE, HeaderMap};

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn accept_language_combines_multiple_header_lines() {
        let mut headers = HeaderMap::new();
        headers.append(ACCEPT_LANGUAGE, HeaderValue::from_static("en;q=0.4"));
        headers.append(ACCEPT_LANGUAGE, HeaderValue::from_static("es;q=0.9"));
        assert_eq!(Locale::from_headers(&headers), Locale::Es);
    }

    #[test]
    fn accept_language_defaults_to_english() {
        assert_eq!(Locale::from_accept_language(None), Locale::En);
        assert_eq!(Locale::from_accept_language(Some("")), Locale::En);
        assert_eq!(
            Locale::from_accept_language(Some("fr-FR,fr;q=0.9")),
            Locale::En
        );
    }

    #[test]
    fn accept_language_selects_spanish() {
        assert_eq!(
            Locale::from_accept_language(Some("es-ES,es;q=0.9,en;q=0.8")),
            Locale::Es
        );
        assert_eq!(Locale::from_accept_language(Some("es")), Locale::Es);
        assert_eq!(Locale::from_accept_language(Some("ES-mx")), Locale::Es);
    }

    #[test]
    fn accept_language_respects_quality_values() {
        assert_eq!(
            Locale::from_accept_language(Some("en;q=0.4, es;q=0.9")),
            Locale::Es
        );
        assert_eq!(
            Locale::from_accept_language(Some("es;q=0.3, en;q=0.8")),
            Locale::En
        );
    }

    #[test]
    fn accept_language_ignores_zero_quality() {
        assert_eq!(
            Locale::from_accept_language(Some("es;q=0, en;q=1")),
            Locale::En
        );
        assert_eq!(Locale::from_accept_language(Some("es;q=0")), Locale::En);
    }

    #[test]
    fn accept_language_keeps_first_preference_on_tie() {
        assert_eq!(
            Locale::from_accept_language(Some("es;q=0.8, en;q=0.8")),
            Locale::Es
        );
        assert_eq!(
            Locale::from_accept_language(Some("en;q=0.8, es;q=0.8")),
            Locale::En
        );
    }

    #[test]
    fn render_success_english_copy() {
        let html = render(Locale::En, CallbackOutcome::Success);
        assert!(html.contains(r#"<html lang="en">"#));
        assert!(html.contains("<title>Authorization received · Rook</title>"));
        assert!(html.contains("Authorization received"));
        assert!(html.contains("Account linked"));
        assert!(html.contains("Completed"));
        assert!(html.contains("AI Gateway"));
        assert!(!html.contains("<script"));
    }

    #[test]
    fn render_success_spanish_copy() {
        let html = render(Locale::Es, CallbackOutcome::Success);
        assert!(html.contains(r#"<html lang="es">"#));
        assert!(html.contains("Autorización recibida"));
        assert!(html.contains("Cuenta vinculada"));
        assert!(html.contains("Completado"));
    }

    #[test]
    fn render_cancelled_copy_in_both_languages() {
        let en = render(Locale::En, CallbackOutcome::Cancelled);
        assert!(en.contains("Authorization cancelled"));
        assert!(en.contains("Not started"));

        let es = render(Locale::Es, CallbackOutcome::Cancelled);
        assert!(es.contains("Autorización cancelada"));
        assert!(es.contains("No iniciada"));
    }

    #[test]
    fn render_error_copy_in_both_languages() {
        let en = render(Locale::En, CallbackOutcome::Error);
        assert!(en.contains("Authorization failed"));
        assert!(en.contains("Not completed"));

        let es = render(Locale::Es, CallbackOutcome::Error);
        assert!(es.contains("No se pudo autorizar"));
        assert!(es.contains("No completada"));
    }

    #[test]
    fn render_leaves_no_placeholders() {
        for locale in [Locale::En, Locale::Es] {
            for outcome in [
                CallbackOutcome::Success,
                CallbackOutcome::Cancelled,
                CallbackOutcome::Error,
            ] {
                let html = render(locale, outcome);
                assert!(
                    !html.contains("{{") && !html.contains("}}"),
                    "unreplaced placeholder for {locale:?}/{outcome:?}"
                );
            }
        }
    }

    #[test]
    fn render_is_self_contained() {
        let html = render(Locale::En, CallbackOutcome::Success);
        assert!(html.contains(r#"aria-label="Rook""#));
        assert!(!html.contains("<script"));
        assert!(!html.contains("<link"));
        assert!(!html.contains("<img"));
    }
}
