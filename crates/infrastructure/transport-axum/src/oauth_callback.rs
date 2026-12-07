//! Branded standalone HTML for the OAuth authorization callback tab.
//!
//! The callback runs outside the Vue SPA, so this page is intentionally
//! self-contained: no JavaScript, no external assets and no build coupling to
//! the dashboard bundle. The wordmark and the CSS are inlined so the page
//! renders even when the dashboard assets are unavailable or the session
//! cookie is no longer valid.

use axum::http::{header::ACCEPT_LANGUAGE, HeaderMap};

const TEMPLATE: &str = include_str!("oauth_callback_template.html");
const WORDMARK: &str = include_str!("oauth_callback_wordmark.svg");

const ICON_CHECK: &str = r#"<svg class="glyph" viewBox="0 0 24 24" fill="none" aria-hidden="true"><path d="M5 12.6 10 17.6 20 6.6" stroke="currentColor" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round"/></svg>"#;
const ICON_CROSS: &str = r#"<svg class="glyph" viewBox="0 0 24 24" fill="none" aria-hidden="true"><path d="M7 7l10 10M17 7 7 17" stroke="currentColor" stroke-width="2.4" stroke-linecap="round"/></svg>"#;
const ICON_ALERT: &str = r#"<svg class="glyph" viewBox="0 0 24 24" fill="none" aria-hidden="true"><path d="M12 5.5v9" stroke="currentColor" stroke-width="2.4" stroke-linecap="round"/><circle cx="12" cy="18.5" r="1.4" fill="currentColor"/></svg>"#;

const STEP_CHECK: &str = r#"<svg class="step-check" viewBox="0 0 24 24" fill="none" aria-hidden="true"><path d="M4.5 12.5 9.5 17.5 19.5 6.5" stroke="currentColor" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round"/></svg>"#;
const STEP_CROSS: &str = r#"<svg class="step-alert" viewBox="0 0 24 24" fill="none" aria-hidden="true"><path d="M6.5 6.5l11 11M17.5 6.5l-11 11" stroke="currentColor" stroke-width="2.6" stroke-linecap="round"/></svg>"#;
const STEP_DOT: &str = r#"<span class="step-dot" aria-hidden="true"></span>"#;
const STEP_DOT_MUTED: &str = r#"<span class="step-dot step-dot--muted" aria-hidden="true"></span>"#;

/// Supported languages for the callback page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Locale {
    En,
    Es,
}

impl Locale {
    /// Resolve the page language from the browser's `Accept-Language` header.
    ///
    /// The dashboard uses the same two locales and falls back to English, so
    /// the callback mirrors that policy.
    pub fn from_headers(headers: &HeaderMap) -> Self {
        // HTTP allows multiple `Accept-Language` field lines, and their values
        // form one comma-separated list. `HeaderMap::get` returns only the
        // first line, so read every line here.
        let joined = headers
            .get_all(ACCEPT_LANGUAGE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .collect::<Vec<_>>()
            .join(",");
        Self::from_accept_language((!joined.is_empty()).then_some(joined.as_str()))
    }

    pub fn from_accept_language(value: Option<&str>) -> Self {
        let Some(value) = value else {
            return Self::En;
        };
        let mut best: Option<(f64, Self)> = None;
        for part in value.split(',') {
            let mut pieces = part.trim().split(';');
            let tag = pieces.next().unwrap_or("").trim().to_ascii_lowercase();
            let primary = tag.split('-').next().unwrap_or("");
            let quality = pieces
                .next()
                .and_then(|parameter| {
                    let parameter = parameter.trim().to_ascii_lowercase();
                    parameter
                        .strip_prefix("q=")
                        .and_then(|quality| quality.parse::<f64>().ok())
                })
                .unwrap_or(1.0);
            if !quality.is_finite() || quality <= 0.0 {
                continue;
            }
            let locale = match primary {
                "es" => Self::Es,
                "en" => Self::En,
                _ => continue,
            };
            match best {
                Some((best_quality, _)) if quality <= best_quality => {}
                _ => best = Some((quality, locale)),
            }
        }
        best.map_or(Self::En, |(_, locale)| locale)
    }

    const fn tag(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Es => "es",
        }
    }
}

/// Terminal state the callback tab presents to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallbackOutcome {
    Success,
    Cancelled,
    Error,
}

struct PageCopy {
    title: &'static str,
    eyebrow: &'static str,
    description: &'static str,
    icon: &'static str,
    step_one_icon: &'static str,
    step_one: &'static str,
    step_two_icon: &'static str,
    step_two: &'static str,
    step_two_state: &'static str,
    closing: &'static str,
}

/// Render the complete callback document for the selected language and state.
///
/// All copy is static and controlled by the server; no query parameter is
/// interpolated into the document.
pub fn render(locale: Locale, outcome: CallbackOutcome) -> String {
    let copy = copy_for(locale, outcome);
    let doc_title = format!("{} · Rook", copy.title);
    TEMPLATE
        .replace("{{LANG}}", locale.tag())
        .replace("{{DOC_TITLE}}", &doc_title)
        .replace("{{WORDMARK}}", WORDMARK)
        .replace("{{ICON}}", copy.icon)
        .replace("{{EYEBROW}}", copy.eyebrow)
        .replace("{{TITLE}}", copy.title)
        .replace("{{DESCRIPTION}}", copy.description)
        .replace("{{STEP_ONE_ICON}}", copy.step_one_icon)
        .replace("{{STEP_ONE}}", copy.step_one)
        .replace("{{STEP_TWO_ICON}}", copy.step_two_icon)
        .replace("{{STEP_TWO}}", copy.step_two)
        .replace("{{STEP_TWO_STATE}}", copy.step_two_state)
        .replace("{{CLOSING}}", copy.closing)
}

fn copy_for(locale: Locale, outcome: CallbackOutcome) -> PageCopy {
    match outcome {
        CallbackOutcome::Success => success_copy(locale),
        CallbackOutcome::Cancelled => cancelled_copy(locale),
        CallbackOutcome::Error => error_copy(locale),
    }
}

fn success_copy(locale: Locale) -> PageCopy {
    match locale {
        Locale::En => PageCopy {
            title: "Authorization received",
            eyebrow: "Account authorization",
            description: "Rook linked the account successfully. Return to the original Rook tab to confirm the result.",
            icon: ICON_CHECK,
            step_one_icon: STEP_CHECK,
            step_one: "Authorization received",
            step_two_icon: STEP_DOT,
            step_two: "Account linked",
            step_two_state: "Completed",
            closing: "You can close this tab.",
        },
        Locale::Es => PageCopy {
            title: "Autorización recibida",
            eyebrow: "Autorización de cuenta",
            description: "Rook vinculó la cuenta correctamente. Vuelve a la pestaña original de Rook para confirmar el resultado.",
            icon: ICON_CHECK,
            step_one_icon: STEP_CHECK,
            step_one: "Autorización recibida",
            step_two_icon: STEP_DOT,
            step_two: "Cuenta vinculada",
            step_two_state: "Completado",
            closing: "Puedes cerrar esta pestaña.",
        },
    }
}

fn cancelled_copy(locale: Locale) -> PageCopy {
    match locale {
        Locale::En => PageCopy {
            title: "Authorization cancelled",
            eyebrow: "Account authorization",
            description: "No changes were made. Return to Rook and start the connection again when you are ready.",
            icon: ICON_CROSS,
            step_one_icon: STEP_CROSS,
            step_one: "Authorization cancelled",
            step_two_icon: STEP_DOT_MUTED,
            step_two: "Account linking",
            step_two_state: "Not started",
            closing: "You can close this tab.",
        },
        Locale::Es => PageCopy {
            title: "Autorización cancelada",
            eyebrow: "Autorización de cuenta",
            description: "No se realizaron cambios. Vuelve a Rook e inicia la conexión de nuevo cuando quieras.",
            icon: ICON_CROSS,
            step_one_icon: STEP_CROSS,
            step_one: "Autorización cancelada",
            step_two_icon: STEP_DOT_MUTED,
            step_two: "Vinculación de cuenta",
            step_two_state: "No iniciada",
            closing: "Puedes cerrar esta pestaña.",
        },
    }
}

fn error_copy(locale: Locale) -> PageCopy {
    match locale {
        Locale::En => PageCopy {
            title: "Authorization failed",
            eyebrow: "Account authorization",
            description: "Rook could not complete the account link. The authorization may have expired or already been used. Return to Rook and try again.",
            icon: ICON_ALERT,
            step_one_icon: STEP_CROSS,
            step_one: "Authorization failed",
            step_two_icon: STEP_DOT_MUTED,
            step_two: "Account linking",
            step_two_state: "Not completed",
            closing: "You can close this tab.",
        },
        Locale::Es => PageCopy {
            title: "No se pudo autorizar",
            eyebrow: "Autorización de cuenta",
            description: "Rook no pudo completar el vínculo de la cuenta. La autorización puede haber expirado o ya haberse usado. Vuelve a Rook e inténtalo de nuevo.",
            icon: ICON_ALERT,
            step_one_icon: STEP_CROSS,
            step_one: "Autorización fallida",
            step_two_icon: STEP_DOT_MUTED,
            step_two: "Vinculación de cuenta",
            step_two_state: "No completada",
            closing: "Puedes cerrar esta pestaña.",
        },
    }
}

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
