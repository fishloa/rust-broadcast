//! The headers of a received message, read best effort: one that cannot be used is a report.

use broadcast_core::damage::{Damage, DamageKind, Severity};
use broadcast_core::error::{InvalidField, WireError};
use rtsp_types::Headers;
use rtsp_types::headers::{self, HeaderName as WireName};
use url::Url;

use super::request::wire_name;
use crate::Method;
use crate::lex::LIST_SEP;
use crate::lex::scan;
use crate::play::on_connected_authority;
use crate::sdp::same_authority;
use crate::v2::{
    Connection, HeaderError, HeaderFault, HeaderLimits, HeaderName, Parsed, Reading,
    TransportAnswer, TransportOffer, TransportSpec,
};

const NOT_USED: &str = "header";

pub(super) struct HeaderReader<'r> {
    headers: &'r Headers,
    limits: &'r HeaderLimits,
    reports: Vec<Damage>,
}

fn dropped(header: &'static str, why: &'static str, severity: Severity) -> Damage {
    Damage::new(DamageKind::MetadataSkipped, severity, header)
        .with_cause(WireError::InvalidField(InvalidField::new(NOT_USED, why)))
}

impl<'r> HeaderReader<'r> {
    pub(super) const fn new(headers: &'r Headers, limits: &'r HeaderLimits) -> Self {
        Self {
            headers,
            limits,
            reports: Vec::new(),
        }
    }

    pub(super) fn into_reports(self) -> Vec<Damage> {
        self.reports
    }

    pub(super) fn text(&self, name: &WireName) -> Option<&str> {
        self.headers.get(name).map(|value| value.as_str())
    }

    fn typed<T>(
        &mut self,
        header: HeaderName,
        parse: impl FnOnce(String, &HeaderLimits, Reading) -> Result<Parsed<T>, HeaderError>,
    ) -> Option<Parsed<T>> {
        let text = self.text(&wire_name(header)?)?.to_owned();
        match parse(text, self.limits, Reading::BestEffort) {
            Ok(parsed) => Some(parsed),
            Err(error) => {
                let earlier = error.reports();
                let is_told = earlier.iter().any(|report| {
                    report.fault() == error.fault() && report.element() == error.element()
                });
                self.reports
                    .extend(earlier.iter().cloned().map(Damage::from));
                if !is_told {
                    self.reports.push(error.into());
                }
                None
            }
        }
    }

    pub(super) fn value<T>(
        &mut self,
        header: HeaderName,
        parse: impl FnOnce(String, &HeaderLimits, Reading) -> Result<Parsed<T>, HeaderError>,
    ) -> Option<T> {
        let (value, reports) = self.typed(header, parse)?.into_parts();
        self.reports.extend(reports.into_iter().map(Damage::from));
        Some(value)
    }

    /// A header that must be understood whole or not at all: `None` when it is not there, `Some(None)`
    /// when any part of it is broken. Nothing is reported.
    pub(super) fn strict<T>(
        &self,
        header: HeaderName,
        parse: impl FnOnce(String, &HeaderLimits, Reading) -> Result<Parsed<T>, HeaderError>,
    ) -> Option<Option<T>> {
        let text = self.text(&wire_name(header)?)?.to_owned();
        let parsed = parse(text, self.limits, Reading::Strict);
        Some(parsed.ok().map(|parsed| parsed.into_parts().0))
    }

    /// Whether the sender closes the connection after this request and response (RFC 7826 §18.12).
    pub(super) fn closes(&mut self) -> bool {
        self.value(HeaderName::Connection, Connection::parse)
            .is_some_and(|connection| connection.closes())
    }

    /// Reports a value that was read and cannot be used.
    pub(super) fn unusable(&mut self, what: &'static str, why: &'static str) {
        self.reports.push(dropped(what, why, Severity::Degraded));
    }

    /// Reports a header that RFC 7826 makes mandatory and that is not there. One that is there and
    /// broken has a report already.
    pub(super) fn need(&mut self, header: &WireName, name: &'static str) {
        if self.headers.get(header).is_none() {
            self.reports
                .push(dropped(name, "missing", Severity::Informational));
        }
    }

    /// [`need`](Self::need) for a header with a type.
    pub(super) fn need_typed(&mut self, header: HeaderName) {
        if let Some(name) = wire_name(header) {
            self.need(&name, header.name());
        }
    }

    /// `Public` and `Allow` (RFC 7826 §18.6, §18.39).
    pub(super) fn methods(&mut self, name: &WireName) -> Vec<Method> {
        let Some(text) = self.text(name) else {
            return Vec::new();
        };
        let listed = scan::split_list(text, LIST_SEP);
        if listed.len() > self.limits.max_list_items {
            let what = if *name == headers::ALLOW {
                "Allow"
            } else {
                "Public"
            };
            self.reports
                .push(dropped(what, "too many methods", Severity::Degraded));
            return Vec::new();
        }
        listed
            .into_iter()
            .filter_map(|method| Method::try_from(method).ok())
            .collect()
    }

    /// The specification in use, or `None` with a report when the stream cannot be received.
    ///
    /// §18.54 has every parameter of a specification understood, or the specification ignored. That
    /// holds here too, although an answer has no other one to fall back on: what an unknown
    /// parameter changes about the transport is exactly what the client does not know. A known
    /// parameter that is broken is another matter, since its absence is defined: it is left out.
    pub(super) fn transport(&mut self, offer: &TransportOffer) -> Option<TransportSpec> {
        const HEADER: &str = HeaderName::Transport.name();
        let lost = |cause| {
            let lost = Damage::new(DamageKind::TrackDropped, Severity::Degraded, HEADER);
            match cause {
                Some(cause) => lost.with_cause(cause),
                None => lost,
            }
        };
        let Some(parsed) = self.typed(HeaderName::Transport, TransportAnswer::parse) else {
            self.reports.push(lost(None));
            return None;
        };
        let (answer, reports) = parsed.into_parts();
        let mut unknown = None;
        for report in reports {
            let is_unknown = matches!(report.fault(), HeaderFault::NotUnderstood(_));
            let report = Damage::from(report);
            if is_unknown {
                unknown = unknown.or(Some(lost(report.cause())));
            } else {
                self.reports.push(report);
            }
        }
        if let Some(unknown) = unknown {
            self.reports.push(unknown);
            return None;
        }
        let spec = answer.spec();
        let offered = offer.understood().any(|offered| {
            offered.route().name() == spec.route().name() && offered.delivery() == spec.delivery()
        });
        if !offered {
            let cause = InvalidField::new(HEADER, "not one of the offered transports");
            self.reports
                .push(lost(Some(WireError::InvalidField(cause))));
            return None;
        }
        Some(spec.clone())
    }

    /// The absolute URI of a header that holds one, in double quotes or not (RFC 7826 §18). The value
    /// is not repeated in the report.
    pub(super) fn uri(
        &mut self,
        name: &WireName,
        what: &'static str,
        request_uri: &Url,
    ) -> Option<Url> {
        let text = self.text(name)?.trim();
        let uri = match scan::unquote_whole(text) {
            Some(Ok(quoted)) => request_uri.join(&quoted),
            _ => request_uri.join(text),
        };
        if uri.is_err() {
            self.reports
                .push(dropped(what, "not a URI", Severity::Degraded));
        }
        uri.ok()
    }

    /// The absolute URI of a header that holds exactly one (RFC 7826 §18.28 for `Location`), in double
    /// quotes or not. An empty or relative value is a report and no URI: joining it to a base would
    /// name some server the header did not.
    pub(super) fn absolute_uri(&mut self, name: &WireName, what: &'static str) -> Option<Url> {
        let text = self.text(name)?.trim();
        let text = match scan::unquote_whole(text) {
            Some(Ok(quoted)) => quoted,
            _ => text.to_owned(),
        };
        let uri = Url::parse(&text);
        if uri.is_err() {
            self.reports
                .push(dropped(what, "not an absolute URI", Severity::Degraded));
        }
        uri.ok()
    }

    /// The base of the control URIs of a description (RFC 7826 App. D.1.1). A base on another server,
    /// as one behind address translation announces, gives its path only.
    pub(super) fn base(&mut self, request_uri: &Url) -> Url {
        const FIELDS: [(WireName, &str); 2] = [
            (headers::CONTENT_BASE, "Content-Base"),
            (headers::CONTENT_LOCATION, "Content-Location"),
        ];
        for (name, what) in FIELDS {
            let Some(base) = self.uri(&name, what, request_uri) else {
                continue;
            };
            if same_authority(&base, request_uri) {
                return base;
            }
            self.reports.push(dropped(
                what,
                "names another server",
                Severity::Informational,
            ));
            return on_connected_authority(request_uri, &base);
        }
        request_uri.clone()
    }
}
