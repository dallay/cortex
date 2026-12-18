//! Branded standalone HTML for the OAuth authorization callback tab.
//!
//! The callback runs outside the Vue SPA, so this page is intentionally
//! self-contained: no JavaScript, no external assets and no build coupling to
//! the dashboard bundle. The wordmark and the CSS are inlined so the page
//! renders even when dashboard assets are unavailable or the session cookie
//! is not sent by the external identity provider.

use http::{header::ACCEPT_LANGUAGE, HeaderMap};

const TEMPLATE: &str = include_str!("../../transport-axum/src/oauth_callback_template.html");
const WORDMARK: &str = include_str!("../../transport-axum/src/oauth_callback_wordmark.svg");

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
