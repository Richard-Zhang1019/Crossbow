//! Structured, strictly redacted configuration diagnostics shared by the
//! renderer, sing-box converter, import inspector, and desktop notifications.
//!
//! Security contract: `subject` only ever carries allowlisted field names or
//! sanitized ASCII protocol/option tokens (never raw node names, hostnames,
//! URLs, passwords, or secrets).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiagnosticSeverity {
    Warning,
    Info,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigDiagnostic {
    pub severity: DiagnosticSeverity,
    pub code: String,
    pub subject: String,
    pub count: usize,
}

/// Sanitize a diagnostic subject token to lowercase ASCII `[a-z0-9._-]`,
/// capped at 32 chars. Any unexpected value degrades to `"other"`.
pub(crate) fn sanitize_subject(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty()
        || trimmed.len() > 32
        || !trimmed.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.')
        })
    {
        return "other".into();
    }
    trimmed
}

/// Append a diagnostic, folding identical `(severity, code, subject)` entries
/// by incrementing `count`.
pub(crate) fn push_diagnostic(
    list: &mut Vec<ConfigDiagnostic>,
    severity: DiagnosticSeverity,
    code: impl Into<String>,
    subject: &str,
) {
    let code = code.into();
    let subject = sanitize_subject(subject);
    if let Some(existing) = list
        .iter_mut()
        .find(|d| d.severity == severity && d.code == code && d.subject == subject)
    {
        existing.count = existing.count.saturating_add(1);
    } else {
        list.push(ConfigDiagnostic {
            severity,
            code,
            subject,
            count: 1,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_subject_rejects_arbitrary_strings() {
        assert_eq!(sanitize_subject("reality-opts"), "reality-opts");
        assert_eq!(sanitize_subject("ws-opts.path"), "ws-opts.path");
        assert_eq!(sanitize_subject("SNELL"), "snell");
        assert_eq!(sanitize_subject("HK-01 secret node"), "other");
        assert_eq!(sanitize_subject("https://example.com"), "other");
        assert_eq!(sanitize_subject(""), "other");
        assert_eq!(sanitize_subject("a".repeat(33).as_str()), "other");
    }

    #[test]
    fn push_diagnostic_folds_duplicates() {
        let mut list = Vec::new();
        push_diagnostic(
            &mut list,
            DiagnosticSeverity::Warning,
            "singbox.proxy_skipped",
            "snell",
        );
        push_diagnostic(
            &mut list,
            DiagnosticSeverity::Warning,
            "singbox.proxy_skipped",
            "snell",
        );
        push_diagnostic(
            &mut list,
            DiagnosticSeverity::Warning,
            "singbox.proxy_skipped",
            "reality-opts",
        );
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].count, 2);
        assert_eq!(list[1].count, 1);
    }
}
