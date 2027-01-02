//! Project findings recorded by hand, following ui.ManualIssue.
use super::{
    Project,
    issue::{Confidence, Severity},
};
use crate::{Issue, issue_report::Attachments};

/// Take ownership of the evidence when the form opens. A pending message can
/// leave the queue long before the user finishes describing the finding.
pub struct ManualIssue {
    pub title: String,
    pub severity: Severity,
    pub confidence: Confidence,
    pub evidence: String,
    payload: Issue,
}

impl ManualIssue {
    pub fn new(url: &url::Url, request: Vec<u8>, response: Option<Vec<u8>>) -> Self {
        Self {
            title: String::new(),
            severity: Severity::Medium,
            confidence: Confidence::Firm,
            evidence: String::new(),
            payload: Issue {
                host: url.origin().ascii_serialization(),
                path: url.path().to_owned(),
                source: "Manual".into(),
                raised_by: "Manual".into(),
                messages: Some(Attachments {
                    request: Some(request.into()),
                    response: response.filter(|bytes| !bytes.is_empty()).map(Into::into),
                }),
                ..Issue::default()
            },
        }
    }

    #[must_use]
    pub fn with_evidence(mut self, evidence: impl Into<String>) -> Self {
        self.evidence = evidence.into();
        self
    }

    pub fn location(&self) -> String {
        format!("{}{}", self.payload.host, self.payload.path)
    }

    pub fn has_response(&self) -> bool {
        self.payload.attachment(true).is_some()
    }

    pub fn record(&self, project: &mut Project, detail: &str) -> Result<(), &'static str> {
        let title = self.title.trim();
        if title.is_empty() {
            return Err("Enter an issue title.");
        }
        // Dedupe.PATH groups by title, service and path, ignoring query values.
        if project.issues.iter().any(|issue| {
            issue.title == title
                && issue.host == self.payload.host
                && issue.path == self.payload.path
        }) {
            return Err("An issue with this title already exists at this path.");
        }
        project.issues.push(Issue {
            title: title.into(),
            time: chrono::Local::now().to_rfc3339(),
            severity: self.severity.to_string(),
            confidence: self.confidence.to_string(),
            detail: detail.trim().into(),
            evidence: self.evidence.trim().into(),
            ..self.payload.clone()
        });
        Ok(())
    }

    pub fn attach_to_existing(
        issue: &mut Issue,
        url: &url::Url,
        request: Vec<u8>,
        response: Option<Vec<u8>>,
        evidence: &str,
    ) {
        let loc = format!("{}{}", url.origin().ascii_serialization(), url.path());
        let resp = response.filter(|bytes| !bytes.is_empty()).map(Into::into);
        match &mut issue.messages {
            Some(attachments) => {
                if attachments.request.is_none() && !request.is_empty() {
                    attachments.request = Some(request.into());
                }
                if attachments.response.is_none() && resp.is_some() {
                    attachments.response = resp;
                }
            }
            None => {
                issue.messages = Some(Attachments {
                    request: Some(request.into()),
                    response: resp,
                });
            }
        }
        let evidence = evidence.trim();
        if !evidence.is_empty() && issue.evidence.trim().is_empty() {
            issue.evidence = evidence.to_owned();
        }
        let primary = format!("{}{}", issue.host, issue.path);
        if loc != primary && !issue.detail.contains(&loc) {
            if !issue.detail.trim().is_empty() {
                issue.detail.push_str("\n\n");
            }
            issue
                .detail
                .push_str(&format!("Additional observed location: {loc}"));
        }
        issue.add_found_by("Manual");
        issue.revision = issue.revision().saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::ManualIssue;
    use crate::reports::Issue;

    #[test]
    fn attaches_traffic_and_deduplicates_identical_evidence_on_existing_issue() {
        let url = url::Url::parse("https://app.test/login?next=/home").unwrap();
        let mut issue = Issue {
            title: "Existing Finding".into(),
            host: url.origin().ascii_serialization(),
            path: url.path().to_owned(),
            ..Issue::default()
        };
        let req = b"GET /login?next=/home HTTP/1.1\r\nHost: app.test\r\n\r\n".to_vec();
        let res = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok".to_vec();
        ManualIssue::attach_to_existing(
            &mut issue,
            &url,
            req.clone(),
            Some(res.clone()),
            "reflected param",
        );
        assert!(issue.messages.as_ref().is_some_and(|m| {
            m.request.as_ref().map(|a| a.bytes()) == Some(req.as_slice())
                && m.response.as_ref().map(|a| a.bytes()) == Some(res.as_slice())
        }));
        assert_eq!(issue.evidence, "reflected param");
        assert!(issue.found_by.iter().any(|s| s == "Manual"));
        assert!(issue.detail.is_empty());

        let second_url = url::Url::parse("https://app.test/profile").unwrap();
        ManualIssue::attach_to_existing(
            &mut issue,
            &second_url,
            req.clone(),
            Some(res.clone()),
            "second evidence ignored when non-empty",
        );
        assert_eq!(issue.evidence, "reflected param");
        assert!(issue.detail.contains("Additional observed location: https://app.test/profile"));
        ManualIssue::attach_to_existing(
            &mut issue,
            &second_url,
            req,
            Some(res),
            "duplicate check",
        );
        assert_eq!(
            issue
                .detail
                .matches("Additional observed location: https://app.test/profile")
                .count(),
            1
        );
    }
}
