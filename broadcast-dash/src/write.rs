//! Serialise the MPD model back to XML (ISO/IEC 23009-1).

use std::io;

use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event};
use quick_xml::{Reader, Writer};

use broadcast_common::xml_chars::is_xml_char;

use crate::duration::xs_duration;
use crate::error::MpdError;
use crate::model::*;
use crate::parse::{
    INFINITY_TOKEN, NEGATIVE_INFINITY_TOKEN, NS_CENC, NS_DVB, NS_MPD, NS_URLPARAM, NS_XLINK,
};
use crate::xs_datetime::format_xs_datetime;

const ROOT_NAME: &str = "MPD";
const BARE_ROOT_TAG: &str = "<MPD>";
const MPD_ROOT_SLACK: usize = 256;
/// Spaces per XML indentation level.
const XML_INDENT_WIDTH: usize = 2;
const PREFIX_SEPARATOR: char = ':';
const PREFIX_DVB: &str = "dvb";
const PREFIX_XLINK: &str = "xlink";
const PREFIX_URLPARAM: &str = "urlparam";
const PREFIX_URLPARAM_2016: &str = "urlparam16";
const NS_URLPARAM_2016: &str = "urn:mpeg:dash:schema:urlparam:2016";
const PREFIX_CENC: &str = "cenc";
const PREFIX_XMLNS: &str = "xmlns";
const PREFIX_XML: &str = "xml";

#[derive(Debug, Default, PartialEq, Eq)]
struct Prefixes {
    dvb: bool,
    xlink: bool,
    urlparam: bool,
    urlparam16: bool,
    cenc: bool,
}

impl Prefixes {
    fn emitted_by(xml: &str) -> Result<Self, MpdError> {
        let mut found = Self::default();
        let mut reader = Reader::from_str(xml);
        loop {
            let event = reader.read_event().map_err(|e| MpdError::Invalid {
                what: "written MPD",
                detail: broadcast_common::xml_error::describe_reader(&e),
            })?;
            let start = match &event {
                Event::Eof => return Ok(found),
                Event::Start(e) | Event::Empty(e) => e,
                _ => continue,
            };
            found.note(start.name().as_ref())?;
            for attr in start.attributes() {
                let attr = attr.map_err(|e| MpdError::Invalid {
                    what: "written MPD",
                    detail: e.to_string(),
                })?;
                found.note(attr.key.as_ref())?;
            }
        }
    }

    fn note(&mut self, qname: &str) -> Result<(), MpdError> {
        let Some((prefix, _)) = qname.split_once(PREFIX_SEPARATOR) else {
            return Ok(());
        };
        match prefix {
            PREFIX_DVB => self.dvb = true,
            PREFIX_XLINK => self.xlink = true,
            PREFIX_URLPARAM => self.urlparam = true,
            PREFIX_URLPARAM_2016 => self.urlparam16 = true,
            PREFIX_CENC => self.cenc = true,
            PREFIX_XMLNS | PREFIX_XML => {}
            other => {
                return Err(MpdError::Invalid {
                    what: "namespace prefix",
                    detail: other.to_owned(),
                });
            }
        }
        Ok(())
    }
}

impl Mpd {
    /// Render the model as an MPD XML document.
    ///
    /// # Errors
    /// [`MpdError::Write`] if the in-memory writer fails (it cannot in
    /// practice), [`MpdError::Invalid`] if a stored instant cannot be
    /// formatted or a stored string holds a character outside the XML 1.0 §2.2
    /// `Char` production.
    pub fn to_xml(&self) -> Result<String, MpdError> {
        let mut w = Writer::new_with_indent(Vec::new(), ' ', XML_INDENT_WIDTH);
        w.write_event(Event::Decl(BytesDecl::new("1.0", Some("utf-8"), None)))
            .map_err(io_err)?;
        w.write_event(Event::Start(BytesStart::new(ROOT_NAME)))
            .map_err(io_err)?;
        let bare_len = w.get_ref().len();
        self.write_body(&mut w)?;
        w.write_event(Event::End(BytesEnd::new(ROOT_NAME)))
            .map_err(io_err)?;
        let doc = w.into_inner();
        let root_at = bare_len - BARE_ROOT_TAG.len();
        let (head_sep, rest) = (&doc[..root_at], &doc[bare_len..]);
        let used = Prefixes::emitted_by(&String::from_utf8_lossy(&doc[root_at..]))?;
        let mut root_writer = Writer::new_with_indent(Vec::new(), ' ', XML_INDENT_WIDTH);
        root_writer
            .write_event(Event::Start(self.root_start(&used)?))
            .map_err(io_err)?;
        let mut out = Vec::with_capacity(doc.len() + MPD_ROOT_SLACK);
        out.extend_from_slice(head_sep);
        out.extend_from_slice(&root_writer.into_inner());
        out.extend_from_slice(rest);
        let mut out = String::from_utf8_lossy(&out).into_owned();
        out.push('\n');
        refuse_illegal_chars(&out)?;
        Ok(out)
    }

    fn root_start(&self, ns: &Prefixes) -> Result<BytesStart<'static>, MpdError> {
        let mut root = BytesStart::new(ROOT_NAME);
        root.push_attribute(("xmlns", NS_MPD));
        if ns.dvb {
            root.push_attribute(("xmlns:dvb", NS_DVB));
        }
        if ns.xlink {
            root.push_attribute(("xmlns:xlink", NS_XLINK));
        }
        if ns.urlparam {
            root.push_attribute(("xmlns:urlparam", NS_URLPARAM));
        }
        if ns.urlparam16 {
            root.push_attribute(("xmlns:urlparam16", NS_URLPARAM_2016));
        }
        if !self.profiles.is_empty() {
            root.push_attribute(("profiles", self.profiles.join(",").as_str()));
        }
        root.push_attribute(("type", self.kind.name()));
        if let Some(min_buffer) = self.min_buffer_time.map(xs_duration) {
            root.push_attribute(("minBufferTime", min_buffer.as_str()));
        }
        if ns.cenc {
            root.push_attribute(("xmlns:cenc", NS_CENC));
        }
        if let Some(v) = self.availability_start_time {
            root.push_attribute((
                "availabilityStartTime",
                format_xs_datetime(v)
                    .map_err(|e| MpdError::Invalid {
                        what: "availabilityStartTime",
                        detail: e.to_string(),
                    })?
                    .as_str(),
            ));
        }
        if let Some(v) = self.publish_time {
            root.push_attribute((
                "publishTime",
                format_xs_datetime(v)
                    .map_err(|e| MpdError::Invalid {
                        what: "publishTime",
                        detail: e.to_string(),
                    })?
                    .as_str(),
            ));
        }
        if let Some(v) = self.minimum_update_period {
            root.push_attribute(("minimumUpdatePeriod", xs_duration(v).as_str()));
        }
        if let Some(v) = self.time_shift_buffer_depth {
            root.push_attribute(("timeShiftBufferDepth", xs_duration(v).as_str()));
        }
        if let Some(v) = self.suggested_presentation_delay {
            root.push_attribute(("suggestedPresentationDelay", xs_duration(v).as_str()));
        }
        if let Some(v) = self.media_presentation_duration {
            root.push_attribute(("mediaPresentationDuration", xs_duration(v).as_str()));
        }
        if let Some(v) = &self.id {
            root.push_attribute(("id", v.as_str()));
        }
        if let Some(v) = self.availability_end_time {
            root.push_attribute((
                "availabilityEndTime",
                format_xs_datetime(v)
                    .map_err(|e| MpdError::Invalid {
                        what: "availabilityEndTime",
                        detail: e.to_string(),
                    })?
                    .as_str(),
            ));
        }
        if let Some(v) = self.max_segment_duration {
            root.push_attribute(("maxSegmentDuration", xs_duration(v).as_str()));
        }
        if let Some(v) = self.max_subsegment_duration {
            root.push_attribute(("maxSubsegmentDuration", xs_duration(v).as_str()));
        }
        Ok(root)
    }

    fn write_body(&self, w: &mut Writer<Vec<u8>>) -> Result<(), MpdError> {
        for b in &self.base_urls {
            write_base_url(w, b)?;
        }
        for l in &self.locations {
            let mut e = BytesStart::new("Location");
            if let Some(v) = &l.service_location {
                e.push_attribute(("serviceLocation", v.as_str()));
            }
            write_text_element(w, e, "Location", &l.url)?;
        }
        for pl in &self.patch_locations {
            write_patch_location(w, pl)?;
        }
        for rp in &self.request_params {
            write_request_param(w, rp)?;
        }
        for sd in &self.service_descriptions {
            write_service_description(w, sd)?;
        }
        for p in &self.periods {
            write_period(w, p)?;
        }
        for d in &self.essential_properties {
            write_descriptor(w, "EssentialProperty", d)?;
        }
        for d in &self.supplemental_properties {
            write_descriptor(w, "SupplementalProperty", d)?;
        }
        for u in &self.utc_timings {
            write_utc_timing(w, u)?;
        }
        if let Some(cs) = &self.content_steering {
            write_content_steering(w, cs)?;
        }
        Ok(())
    }
}

fn write_text_element(
    w: &mut Writer<Vec<u8>>,
    e: BytesStart<'_>,
    name: &str,
    text: &str,
) -> Result<(), MpdError> {
    if text.is_empty() {
        return w.write_event(Event::Empty(e)).map_err(io_err);
    }
    w.write_event(Event::Start(e)).map_err(io_err)?;
    w.write_event(Event::Text(BytesText::new(text)))
        .map_err(io_err)?;
    w.write_event(Event::End(BytesEnd::new(name)))
        .map_err(io_err)
}

fn write_utc_timing(w: &mut Writer<Vec<u8>>, u: &UtcTiming) -> Result<(), MpdError> {
    let mut e = BytesStart::new("UTCTiming");
    e.push_attribute(("schemeIdUri", u.scheme_id_uri.as_str()));
    e.push_attribute(("value", u.value.as_str()));
    if let Some(v) = &u.id {
        e.push_attribute(("id", v.as_str()));
    }
    w.write_event(Event::Empty(e)).map_err(io_err)
}

fn write_patch_location(w: &mut Writer<Vec<u8>>, p: &PatchLocation) -> Result<(), MpdError> {
    let mut e = BytesStart::new("PatchLocation");
    if let Some(v) = &p.service_location {
        e.push_attribute(("serviceLocation", v.as_str()));
    }
    if let Some(v) = p.ttl {
        e.push_attribute(("ttl", format_xs_double(v).as_str()));
    }
    write_text_element(w, e, "PatchLocation", &p.url)
}

fn write_content_steering(w: &mut Writer<Vec<u8>>, c: &ContentSteering) -> Result<(), MpdError> {
    let mut e = BytesStart::new("ContentSteering");
    if let Some(v) = &c.default_service_location {
        e.push_attribute(("defaultServiceLocation", v.as_str()));
    }
    if c.query_before_start {
        e.push_attribute(("queryBeforeStart", "true"));
    }
    if let Some(v) = c.client_requirement {
        e.push_attribute(("clientRequirement", if v { "true" } else { "false" }));
    }
    write_text_element(w, e, "ContentSteering", &c.url)
}

fn write_event(w: &mut Writer<Vec<u8>>, ev: &StreamEvent) -> Result<(), MpdError> {
    if let Some(u) = ev.unsupported {
        return Err(MpdError::Unsupported(u));
    }
    let mut e = BytesStart::new("Event");
    e.push_attribute((
        "presentationTime",
        ev.presentation_time.to_string().as_str(),
    ));
    if let Some(v) = ev.duration {
        e.push_attribute(("duration", v.to_string().as_str()));
    }
    if let Some(v) = ev.id {
        e.push_attribute(("id", v.to_string().as_str()));
    }
    if let Some(v) = ev.status {
        e.push_attribute(("status", v.name()));
    }
    if let Some(v) = &ev.message_data {
        e.push_attribute(("messageData", v.as_str()));
    }
    let has_children = !(ev.supplemental_properties.is_empty()
        && ev.essential_properties.is_empty()
        && ev.service_descriptions.is_empty()
        && ev.payload.is_none());
    if !has_children {
        return write_text_element(w, e, "Event", &ev.text);
    }
    w.write_event(Event::Start(e)).map_err(io_err)?;
    if !ev.text.is_empty() {
        w.write_event(Event::Text(BytesText::new(&ev.text)))
            .map_err(io_err)?;
    }
    for sd in &ev.service_descriptions {
        write_service_description(w, sd)?;
    }
    if let Some(p) = &ev.payload {
        write_event_payload(w, p)?;
    }
    for d in &ev.supplemental_properties {
        write_descriptor(w, "SupplementalProperty", d)?;
    }
    for d in &ev.essential_properties {
        write_descriptor(w, "EssentialProperty", d)?;
    }
    w.write_event(Event::End(BytesEnd::new("Event")))
        .map_err(io_err)
}

fn bool_token(v: bool) -> &'static str {
    if v { "true" } else { "false" }
}

fn write_event_payload(w: &mut Writer<Vec<u8>>, p: &EventPayload) -> Result<(), MpdError> {
    match p {
        EventPayload::SelectionInfo(s) => write_selection_info(w, s),
        EventPayload::InsertPresentation(a) => {
            write_alternative_mpd(w, p.name(), push_alternative_attrs(p.name(), a), a)
        }
        EventPayload::ReplacePresentation(r) => {
            let mut e = push_alternative_attrs(p.name(), &r.alternative);
            if let Some(v) = r.return_offset {
                e.push_attribute(("returnOffset", v.to_string().as_str()));
            }
            if let Some(v) = r.clip {
                e.push_attribute(("clip", bool_token(v)));
            }
            if let Some(v) = r.start_with_offset {
                e.push_attribute(("startWithOffset", bool_token(v)));
            }
            write_alternative_mpd(w, p.name(), e, &r.alternative)
        }
    }
}

fn push_alternative_attrs<'a>(name: &'a str, a: &AlternativeMpd) -> BytesStart<'a> {
    let mut e = BytesStart::new(name);
    e.push_attribute((a.uri_attribute.name(), a.uri.as_str()));
    if let Some(v) = a.earliest_resolution_time_offset {
        e.push_attribute(("earliestResolutionTimeOffset", v.to_string().as_str()));
    }
    if let Some(v) = a.service_description_id {
        e.push_attribute(("serviceDescriptionId", v.to_string().as_str()));
    }
    if let Some(v) = a.max_duration {
        e.push_attribute(("maxDuration", v.to_string().as_str()));
    }
    if let Some(v) = a.execute_once {
        e.push_attribute(("executeOnce", bool_token(v)));
    }
    if let Some(v) = a.no_jump {
        e.push_attribute(("noJump", v.to_string().as_str()));
    }
    if let Some(v) = a.skip_after {
        e.push_attribute(("skipAfter", xs_duration(v).as_str()));
    }
    e
}

fn write_alternative_mpd(
    w: &mut Writer<Vec<u8>>,
    name: &str,
    e: BytesStart<'_>,
    a: &AlternativeMpd,
) -> Result<(), MpdError> {
    if a.supplemental_properties.is_empty() {
        return w.write_event(Event::Empty(e)).map_err(io_err);
    }
    w.write_event(Event::Start(e)).map_err(io_err)?;
    for d in &a.supplemental_properties {
        write_descriptor(w, "SupplementalProperty", d)?;
    }
    w.write_event(Event::End(BytesEnd::new(name)))
        .map_err(io_err)
}

fn write_selection_info(w: &mut Writer<Vec<u8>>, s: &SelectionInfo) -> Result<(), MpdError> {
    let mut e = BytesStart::new("SelectionInfo");
    if let Some(v) = &s.selection_info {
        e.push_attribute(("selectionInfo", v.as_str()));
    }
    e.push_attribute(("contactURL", s.contact_url.as_str()));
    w.write_event(Event::Start(e)).map_err(io_err)?;
    for sel in &s.selections {
        let mut se = BytesStart::new("Selection");
        if let Some(v) = sel.data_encoding {
            se.push_attribute(("dataEncoding", v.name()));
        }
        se.push_attribute(("parameter", sel.parameter.as_str()));
        if let Some(v) = &sel.data {
            se.push_attribute(("data", v.as_str()));
        }
        w.write_event(Event::Empty(se)).map_err(io_err)?;
    }
    w.write_event(Event::End(BytesEnd::new("SelectionInfo")))
        .map_err(io_err)
}

fn write_event_stream(w: &mut Writer<Vec<u8>>, es: &EventStream) -> Result<(), MpdError> {
    let mut e = BytesStart::new("EventStream");
    if let Some(x) = &es.xlink {
        write_xlink_attrs(&mut e, x);
    }
    e.push_attribute(("schemeIdUri", es.scheme_id_uri.as_str()));
    if let Some(v) = &es.value {
        e.push_attribute(("value", v.as_str()));
    }
    if let Some(v) = es.timescale {
        e.push_attribute(("timescale", v.get().to_string().as_str()));
    }
    if let Some(v) = es.presentation_time_offset {
        e.push_attribute(("presentationTimeOffset", v.to_string().as_str()));
    }
    w.write_event(Event::Start(e)).map_err(io_err)?;
    for ev in &es.events {
        write_event(w, ev)?;
    }
    for b in &es.base_urls {
        write_base_url(w, b)?;
    }
    for r in &es.request_params {
        write_request_param(w, r)?;
    }
    for d in &es.essential_properties {
        write_descriptor(w, "EssentialProperty", d)?;
    }
    for d in &es.supplemental_properties {
        write_descriptor(w, "SupplementalProperty", d)?;
    }
    w.write_event(Event::End(BytesEnd::new("EventStream")))
        .map_err(io_err)
}

fn write_producer_reference_time(
    w: &mut Writer<Vec<u8>>,
    p: &ProducerReferenceTime,
) -> Result<(), MpdError> {
    let mut e = BytesStart::new("ProducerReferenceTime");
    e.push_attribute(("id", p.id.to_string().as_str()));
    if p.inband {
        e.push_attribute(("inband", "true"));
    }
    if p.kind != ProducerReferenceKind::Encoder {
        e.push_attribute(("type", p.kind.name()));
    }
    if let Some(v) = &p.application_scheme {
        e.push_attribute(("applicationScheme", v.as_str()));
    }
    e.push_attribute(("wallClockTime", p.wall_clock_time.as_str()));
    e.push_attribute(("presentationTime", p.presentation_time.to_string().as_str()));
    match &p.utc_timing {
        None => w.write_event(Event::Empty(e)).map_err(io_err),
        Some(u) => {
            w.write_event(Event::Start(e)).map_err(io_err)?;
            write_utc_timing(w, u)?;
            w.write_event(Event::End(BytesEnd::new("ProducerReferenceTime")))
                .map_err(io_err)
        }
    }
}

fn write_resync(w: &mut Writer<Vec<u8>>, r: &Resync) -> Result<(), MpdError> {
    let mut e = BytesStart::new("Resync");
    if r.kind != 0 {
        e.push_attribute(("type", r.kind.to_string().as_str()));
    }
    if let Some(v) = r.dt {
        e.push_attribute(("dT", v.to_string().as_str()));
    }
    if let Some(v) = r.d_imax {
        e.push_attribute(("dImax", format_xs_double(v).as_str()));
    }
    if let Some(v) = r.d_imin {
        e.push_attribute(("dImin", format_xs_double(v).as_str()));
    }
    if r.marker {
        e.push_attribute(("marker", "true"));
    }
    w.write_event(Event::Empty(e)).map_err(io_err)
}

fn write_label(w: &mut Writer<Vec<u8>>, name: &str, label: &Label) -> Result<(), MpdError> {
    let mut e = BytesStart::new(name);
    if label.id != 0 {
        e.push_attribute(("id", label.id.to_string().as_str()));
    }
    if let Some(v) = &label.lang {
        e.push_attribute(("lang", v.as_str()));
    }
    w.write_event(Event::Start(e)).map_err(io_err)?;
    w.write_event(Event::Text(BytesText::new(&label.text)))
        .map_err(io_err)?;
    w.write_event(Event::End(BytesEnd::new(name)))
        .map_err(io_err)
}

fn write_preselection(w: &mut Writer<Vec<u8>>, p: &Preselection) -> Result<(), MpdError> {
    if let Some(u) = p.unsupported {
        return Err(MpdError::Unsupported(u));
    }
    let mut e = BytesStart::new("Preselection");
    if let Some(v) = &p.id {
        e.push_attribute(("id", v.as_str()));
    }
    e.push_attribute((
        "preselectionComponents",
        p.preselection_components.join(" ").as_str(),
    ));
    if let Some(v) = &p.lang {
        e.push_attribute(("lang", v.as_str()));
    }
    if let Some(v) = p.order {
        e.push_attribute(("order", v.name()));
    }
    if let Some(v) = &p.common.profiles {
        e.push_attribute(("profiles", v.as_str()));
    }
    if let Some(v) = p.common.width {
        e.push_attribute(("width", v.to_string().as_str()));
    }
    if let Some(v) = p.common.height {
        e.push_attribute(("height", v.to_string().as_str()));
    }
    if let Some(v) = &p.common.sar {
        e.push_attribute(("sar", v.as_str()));
    }
    if let Some(v) = &p.common.frame_rate {
        e.push_attribute(("frameRate", v.as_str()));
    }
    if let Some(v) = &p.common.audio_sampling_rate {
        e.push_attribute(("audioSamplingRate", v.as_str()));
    }
    if let Some(v) = &p.common.mime_type {
        e.push_attribute(("mimeType", v.as_str()));
    }
    if let Some(v) = &p.common.codecs {
        e.push_attribute(("codecs", v.as_str()));
    }
    if let Some(v) = p.common.max_playout_rate {
        e.push_attribute(("maxPlayoutRate", format_xs_double(v).as_str()));
    }
    if let Some(v) = p.common.coding_dependency {
        e.push_attribute(("codingDependency", if v { "true" } else { "false" }));
    }
    if let Some(v) = &p.segment_profiles {
        e.push_attribute(("segmentProfiles", v.as_str()));
    }
    if let Some(v) = &p.container_profiles {
        e.push_attribute(("containerProfiles", v.as_str()));
    }
    if let Some(v) = p.maximum_sap_period {
        e.push_attribute(("maximumSAPPeriod", format_xs_double(v).as_str()));
    }
    if let Some(v) = p.start_with_sap {
        e.push_attribute(("startWithSAP", v.to_string().as_str()));
    }
    if let Some(v) = &p.scan_type {
        e.push_attribute(("scanType", v.as_str()));
    }
    if let Some(v) = p.selection_priority {
        e.push_attribute(("selectionPriority", v.to_string().as_str()));
    }
    if let Some(v) = &p.tag {
        e.push_attribute(("tag", v.as_str()));
    }
    w.write_event(Event::Start(e)).map_err(io_err)?;
    for d in &p.frame_packings {
        write_descriptor(w, "FramePacking", d)?;
    }
    for d in &p.audio_channel_configurations {
        write_descriptor(w, "AudioChannelConfiguration", d)?;
    }
    for d in &p.content_protections {
        write_descriptor(w, "ContentProtection", d)?;
    }
    if let Some(d) = &p.output_protection {
        write_descriptor(w, "OutputProtection", d)?;
    }
    for d in &p.essential_properties {
        write_descriptor(w, "EssentialProperty", d)?;
    }
    for d in &p.supplemental_properties {
        write_descriptor(w, "SupplementalProperty", d)?;
    }
    for d in &p.inband_event_streams {
        write_descriptor(w, "InbandEventStream", d)?;
    }
    for l in &p.group_labels {
        write_label(w, "GroupLabel", l)?;
    }
    for l in &p.labels {
        write_label(w, "Label", l)?;
    }
    for t in &p.producer_reference_times {
        write_producer_reference_time(w, t)?;
    }
    for r in &p.resyncs {
        write_resync(w, r)?;
    }
    write_segment_sequence_properties(w, &p.segment_sequence_properties)?;
    for d in &p.accessibilities {
        write_descriptor(w, "Accessibility", d)?;
    }
    for d in &p.roles {
        write_descriptor(w, "Role", d)?;
    }
    for d in &p.ratings {
        write_descriptor(w, "Rating", d)?;
    }
    for d in &p.viewpoints {
        write_descriptor(w, "Viewpoint", d)?;
    }
    w.write_event(Event::End(BytesEnd::new("Preselection")))
        .map_err(io_err)
}

fn write_service_description(
    w: &mut Writer<Vec<u8>>,
    sd: &ServiceDescription,
) -> Result<(), MpdError> {
    let mut e = BytesStart::new("ServiceDescription");
    if let Some(v) = sd.id {
        e.push_attribute(("id", v.to_string().as_str()));
    }
    w.write_event(Event::Start(e)).map_err(io_err)?;
    for scope in &sd.scopes {
        write_descriptor(w, "Scope", scope)?;
    }
    for lat in &sd.latencies {
        write_latency(w, lat)?;
    }
    for pr in &sd.playback_rates {
        let mut pe = BytesStart::new("PlaybackRate");
        push_opt(&mut pe, "min", pr.min.as_deref());
        push_opt(&mut pe, "max", pr.max.as_deref());
        w.write_event(Event::Empty(pe)).map_err(io_err)?;
    }
    for q in &sd.operating_qualities {
        let mut qe = BytesStart::new("OperatingQuality");
        push_opt(&mut qe, "mediaType", q.media_type.as_deref());
        push_num(&mut qe, "min", q.min);
        push_num(&mut qe, "max", q.max);
        push_num(&mut qe, "target", q.target);
        push_opt(&mut qe, "type", q.kind.as_deref());
        push_num(&mut qe, "maxDifference", q.max_difference);
        w.write_event(Event::Empty(qe)).map_err(io_err)?;
    }
    for b in &sd.operating_bandwidths {
        let mut be = BytesStart::new("OperatingBandwidth");
        push_opt(&mut be, "mediaType", b.media_type.as_deref());
        push_num(&mut be, "min", b.min);
        push_num(&mut be, "max", b.max);
        push_num(&mut be, "target", b.target);
        w.write_event(Event::Empty(be)).map_err(io_err)?;
    }
    for c in &sd.content_steerings {
        write_content_steering(w, c)?;
    }
    for r in &sd.client_data_reportings {
        write_client_data_reporting(w, r)?;
    }
    for r in &sd.playback_restrictions {
        let mut re = BytesStart::new("PlaybackRestrictions");
        if let Some(v) = r.skip_after {
            re.push_attribute(("skipAfter", xs_duration(v).as_str()));
        }
        w.write_event(Event::Empty(re)).map_err(io_err)?;
    }
    w.write_event(Event::End(BytesEnd::new("ServiceDescription")))
        .map_err(io_err)?;
    Ok(())
}

fn push_opt(e: &mut BytesStart<'_>, name: &str, value: Option<&str>) {
    if let Some(v) = value {
        e.push_attribute((name, v));
    }
}

fn push_num<T: ToString>(e: &mut BytesStart<'_>, name: &str, value: Option<T>) {
    if let Some(v) = value {
        e.push_attribute((name, v.to_string().as_str()));
    }
}

fn write_latency(w: &mut Writer<Vec<u8>>, lat: &Latency) -> Result<(), MpdError> {
    let mut le = BytesStart::new("Latency");
    push_num(&mut le, "target", lat.target);
    push_num(&mut le, "min", lat.min);
    push_num(&mut le, "max", lat.max);
    push_num(&mut le, "referenceId", lat.reference_id);
    if lat.quality_latencies.is_empty() {
        return w.write_event(Event::Empty(le)).map_err(io_err);
    }
    w.write_event(Event::Start(le)).map_err(io_err)?;
    for q in &lat.quality_latencies {
        let mut qe = BytesStart::new("QualityLatency");
        push_opt(&mut qe, "type", q.kind.as_deref());
        w.write_event(Event::Start(qe)).map_err(io_err)?;
        let list = q
            .values
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(" ");
        w.write_event(Event::Text(BytesText::new(&list)))
            .map_err(io_err)?;
        w.write_event(Event::End(BytesEnd::new("QualityLatency")))
            .map_err(io_err)?;
    }
    w.write_event(Event::End(BytesEnd::new("Latency")))
        .map_err(io_err)
}

fn write_client_data_reporting(
    w: &mut Writer<Vec<u8>>,
    r: &ClientDataReporting,
) -> Result<(), MpdError> {
    let mut e = BytesStart::new("ClientDataReporting");
    e.push_attribute(("schemeIdUri", r.descriptor.scheme_id_uri.as_str()));
    push_opt(&mut e, "value", r.descriptor.value.as_deref());
    push_opt(&mut e, "id", r.descriptor.id.as_deref());
    if let Some(v) = &r.service_locations {
        e.push_attribute(("serviceLocations", v.join(" ").as_str()));
    }
    if let Some(v) = &r.adaptation_sets {
        let list = v.iter().map(u32::to_string).collect::<Vec<_>>().join(" ");
        e.push_attribute(("adaptationSets", list.as_str()));
    }
    if r.cmcd_parameters.is_empty() {
        return w.write_event(Event::Empty(e)).map_err(io_err);
    }
    w.write_event(Event::Start(e)).map_err(io_err)?;
    for p in &r.cmcd_parameters {
        let mut pe = BytesStart::new("CMCDParameters");
        push_num(&mut pe, "version", p.version);
        push_opt(&mut pe, "mode", p.mode.as_deref());
        if let Some(v) = &p.include_in_requests {
            pe.push_attribute(("includeInRequests", v.join(" ").as_str()));
        }
        pe.push_attribute(("keys", p.keys.join(" ").as_str()));
        push_opt(&mut pe, "contentID", p.content_id.as_deref());
        push_opt(&mut pe, "sessionID", p.session_id.as_deref());
        w.write_event(Event::Empty(pe)).map_err(io_err)?;
    }
    w.write_event(Event::End(BytesEnd::new("ClientDataReporting")))
        .map_err(io_err)
}

fn io_err(e: io::Error) -> MpdError {
    MpdError::Write {
        message: e.to_string(),
    }
}

/// The manifest holds a character outside the XML 1.0 §2.2 `Char` production.
///
/// `quick-xml` escapes only the markup characters, so a control character a
/// host stores in a label, a `BaseURL` or an id reaches the document verbatim
/// and every reader rejects it; the completed document is the one place every
/// attribute and text node passes through.
fn refuse_illegal_chars(doc: &str) -> Result<(), MpdError> {
    match doc.chars().find(|&c| !is_xml_char(c)) {
        Some(c) => Err(MpdError::Invalid {
            what: "character outside the XML 1.0 Char production",
            detail: format!("U+{:04X}", u32::from(c)),
        }),
        None => Ok(()),
    }
}

fn write_base_url(w: &mut Writer<Vec<u8>>, b: &BaseUrl) -> Result<(), MpdError> {
    let mut e = BytesStart::new("BaseURL");
    if let Some(v) = &b.service_location {
        e.push_attribute(("serviceLocation", v.as_str()));
    }
    if let Some(v) = b.priority {
        e.push_attribute(("dvb:priority", v.to_string().as_str()));
    }
    if let Some(v) = b.weight {
        e.push_attribute(("dvb:weight", v.to_string().as_str()));
    }
    if let Some(v) = b.availability_time_offset {
        e.push_attribute(("availabilityTimeOffset", format_xs_double(v).as_str()));
    }
    if let Some(v) = b.availability_time_complete {
        e.push_attribute(("availabilityTimeComplete", if v { "true" } else { "false" }));
    }
    if let Some(v) = b.time_shift_buffer_depth {
        e.push_attribute(("timeShiftBufferDepth", xs_duration(v).as_str()));
    }
    if let Some(v) = &b.byte_range {
        e.push_attribute(("byteRange", v.as_str()));
    }
    if let Some(v) = b.range_access {
        e.push_attribute(("rangeAccess", if v { "true" } else { "false" }));
    }
    if b.url.is_empty() && e.attributes().count() == 0 {
        w.write_event(Event::Empty(e)).map_err(io_err)?;
    } else {
        w.write_event(Event::Start(e)).map_err(io_err)?;
        if !b.url.is_empty() {
            w.write_event(Event::Text(BytesText::new(&b.url)))
                .map_err(io_err)?;
        }
        w.write_event(Event::End(BytesEnd::new("BaseURL")))
            .map_err(io_err)?;
    }
    Ok(())
}

fn format_xs_double(v: f64) -> String {
    if v == f64::INFINITY {
        INFINITY_TOKEN.to_string()
    } else if v == f64::NEG_INFINITY {
        NEGATIVE_INFINITY_TOKEN.to_string()
    } else {
        v.to_string()
    }
}

fn write_range(r: &ByteRangeSpec) -> String {
    match r.last {
        Some(l) => format!("{}-{}", r.first, l),
        None => format!("{}-", r.first),
    }
}

fn write_url_type(w: &mut Writer<Vec<u8>>, name: &str, u: &UrlType) -> Result<(), MpdError> {
    let mut e = BytesStart::new(name);
    if let Some(v) = &u.source_url {
        e.push_attribute(("sourceURL", v.as_str()));
    }
    if let Some(v) = &u.range {
        e.push_attribute(("range", write_range(v).as_str()));
    }
    w.write_event(Event::Empty(e)).map_err(io_err)?;
    Ok(())
}

fn write_base_info(
    _w: &mut Writer<Vec<u8>>,
    e: &mut BytesStart<'_>,
    info: &BaseInfo,
) -> Result<(), MpdError> {
    if let Some(v) = info.timescale {
        e.push_attribute(("timescale", v.get().to_string().as_str()));
    }
    if let Some(v) = info.presentation_time_offset {
        e.push_attribute(("presentationTimeOffset", v.to_string().as_str()));
    }
    if let Some(v) = info.ept_delta {
        e.push_attribute(("eptDelta", v.to_string().as_str()));
    }
    if let Some(v) = info.pd_delta {
        e.push_attribute(("pdDelta", v.to_string().as_str()));
    }
    if let Some(v) = info.presentation_duration {
        e.push_attribute(("presentationDuration", v.to_string().as_str()));
    }
    if let Some(v) = info.time_shift_buffer_depth {
        e.push_attribute(("timeShiftBufferDepth", xs_duration(v).as_str()));
    }
    if let Some(v) = &info.index_range {
        e.push_attribute(("indexRange", write_range(v).as_str()));
    }
    if let Some(v) = info.index_range_exact {
        e.push_attribute(("indexRangeExact", if v { "true" } else { "false" }));
    }
    Ok(())
}

fn write_segment_base(w: &mut Writer<Vec<u8>>, sb: &SegmentBase) -> Result<(), MpdError> {
    let mut e = BytesStart::new("SegmentBase");
    write_base_info(w, &mut e, &sb.info)?;
    if let Some(v) = sb.info.availability_time_offset {
        e.push_attribute(("availabilityTimeOffset", format_xs_double(v).as_str()));
    }
    if let Some(v) = sb.info.availability_time_complete {
        e.push_attribute(("availabilityTimeComplete", if v { "true" } else { "false" }));
    }
    let has_init = sb.info.initialization.is_some();
    let has_ri = sb.info.representation_index.is_some();
    if !has_init && !has_ri {
        w.write_event(Event::Empty(e)).map_err(io_err)?;
        return Ok(());
    }
    w.write_event(Event::Start(e)).map_err(io_err)?;
    if let Some(u) = &sb.info.initialization {
        write_url_type(w, "Initialization", u)?;
    }
    if let Some(u) = &sb.info.representation_index {
        write_url_type(w, "RepresentationIndex", u)?;
    }
    w.write_event(Event::End(BytesEnd::new("SegmentBase")))
        .map_err(io_err)?;
    Ok(())
}

fn write_timeline_entry(w: &mut Writer<Vec<u8>>, te: &TimelineEntry) -> Result<(), MpdError> {
    let mut e = BytesStart::new("S");
    if let Some(v) = te.t {
        e.push_attribute(("t", v.to_string().as_str()));
    }
    if let Some(v) = te.n {
        e.push_attribute(("n", v.to_string().as_str()));
    }
    if let Some(v) = te.d {
        e.push_attribute(("d", v.to_string().as_str()));
    }
    if te.r != 0 {
        e.push_attribute(("r", te.r.to_string().as_str()));
    }
    if let Some(v) = te.k {
        e.push_attribute(("k", v.to_string().as_str()));
    }
    if let Some(v) = te.p {
        e.push_attribute(("p", v.to_string().as_str()));
    }
    if let Some(v) = te.p_e {
        e.push_attribute(("pE", v.to_string().as_str()));
    }
    if let Some(v) = te.ssp {
        e.push_attribute(("ssp", v.to_string().as_str()));
    }
    w.write_event(Event::Empty(e)).map_err(io_err)?;
    Ok(())
}

fn write_pattern(w: &mut Writer<Vec<u8>>, pattern: &Pattern) -> Result<(), MpdError> {
    let mut e = BytesStart::new("Pattern");
    e.push_attribute(("id", pattern.id.to_string().as_str()));
    w.write_event(Event::Start(e)).map_err(io_err)?;
    for run in &pattern.runs {
        let mut pe = BytesStart::new("P");
        if let Some(v) = run.d {
            pe.push_attribute(("d", v.to_string().as_str()));
        }
        if run.r != 0 {
            pe.push_attribute(("r", run.r.to_string().as_str()));
        }
        if let Some(v) = run.k {
            pe.push_attribute(("k", v.to_string().as_str()));
        }
        if let Some(v) = run.ssp {
            pe.push_attribute(("ssp", v.to_string().as_str()));
        }
        w.write_event(Event::Empty(pe)).map_err(io_err)?;
    }
    w.write_event(Event::End(BytesEnd::new("Pattern")))
        .map_err(io_err)?;
    Ok(())
}

fn write_segment_sequence_properties(
    w: &mut Writer<Vec<u8>>,
    props: &[SegmentSequenceProperties],
) -> Result<(), MpdError> {
    for sp in props {
        let mut e = BytesStart::new("SegmentSequenceProperties");
        if sp.sap_type != 0 {
            e.push_attribute(("sapType", sp.sap_type.to_string().as_str()));
        }
        if sp.cadence != 1 {
            e.push_attribute(("cadence", sp.cadence.to_string().as_str()));
        }
        if !sp.event {
            e.push_attribute(("event", "false"));
        }
        if !sp.alignment.is_empty() {
            e.push_attribute(("alignment", sp.alignment.join(" ").as_str()));
        }
        w.write_event(Event::Empty(e)).map_err(io_err)?;
    }
    Ok(())
}

fn write_multi_extras(e: &mut BytesStart<'_>, m: &MultiInfo) {
    if let Some(v) = m.k {
        e.push_attribute(("k", v.to_string().as_str()));
    }
    if let Some(v) = m.tolerance {
        e.push_attribute(("tolerance", v.to_string().as_str()));
    }
    if let Some(v) = m.end_sub_number {
        e.push_attribute(("endSubNumber", v.to_string().as_str()));
    }
}

fn write_timeline(w: &mut Writer<Vec<u8>>, t: &SegmentTimeline) -> Result<(), MpdError> {
    let e = BytesStart::new("SegmentTimeline");
    w.write_event(Event::Start(e)).map_err(io_err)?;
    for pattern in &t.patterns {
        write_pattern(w, pattern)?;
    }
    for te in &t.entries {
        write_timeline_entry(w, te)?;
    }
    w.write_event(Event::End(BytesEnd::new("SegmentTimeline")))
        .map_err(io_err)?;
    Ok(())
}

fn write_segment_list(w: &mut Writer<Vec<u8>>, sl: &SegmentList) -> Result<(), MpdError> {
    let mut e = BytesStart::new("SegmentList");
    write_base_info(w, &mut e, &sl.multi.base)?;
    if let Some(v) = sl.multi.base.availability_time_offset {
        e.push_attribute(("availabilityTimeOffset", format_xs_double(v).as_str()));
    }
    if let Some(v) = sl.multi.base.availability_time_complete {
        e.push_attribute(("availabilityTimeComplete", if v { "true" } else { "false" }));
    }
    if let Some(v) = sl.multi.duration {
        e.push_attribute(("duration", v.to_string().as_str()));
    }
    if let Some(v) = sl.multi.start_number {
        e.push_attribute(("startNumber", v.to_string().as_str()));
    }
    if let Some(v) = sl.multi.end_number {
        e.push_attribute(("endNumber", v.to_string().as_str()));
    }
    write_multi_extras(&mut e, &sl.multi);
    if let Some(x) = &sl.xlink {
        e.push_attribute(("xlink:href", x.href.as_str()));
        if x.actuate != Actuate::OnRequest {
            e.push_attribute(("xlink:actuate", x.actuate.name()));
        }
    }
    let has_children = sl.multi.base.initialization.is_some()
        || sl.multi.base.representation_index.is_some()
        || sl.multi.timeline.is_some()
        || sl.multi.bitstream_switching.is_some()
        || !sl.urls.is_empty();
    if !has_children {
        w.write_event(Event::Empty(e)).map_err(io_err)?;
        return Ok(());
    }
    w.write_event(Event::Start(e)).map_err(io_err)?;
    if let Some(u) = &sl.multi.base.initialization {
        write_url_type(w, "Initialization", u)?;
    }
    if let Some(u) = &sl.multi.base.representation_index {
        write_url_type(w, "RepresentationIndex", u)?;
    }
    if let Some(t) = &sl.multi.timeline {
        write_timeline(w, t)?;
    }
    if let Some(u) = &sl.multi.bitstream_switching {
        write_url_type(w, "BitstreamSwitching", u)?;
    }
    for u in &sl.urls {
        write_segment_url(w, u)?;
    }
    w.write_event(Event::End(BytesEnd::new("SegmentList")))
        .map_err(io_err)?;
    Ok(())
}

fn write_segment_url(w: &mut Writer<Vec<u8>>, u: &SegmentUrl) -> Result<(), MpdError> {
    let mut e = BytesStart::new("SegmentURL");
    if let Some(v) = &u.media {
        e.push_attribute(("media", v.as_str()));
    }
    if let Some(v) = &u.media_range {
        e.push_attribute(("mediaRange", write_range(v).as_str()));
    }
    if let Some(v) = &u.index {
        e.push_attribute(("index", v.as_str()));
    }
    if let Some(v) = &u.index_range {
        e.push_attribute(("indexRange", write_range(v).as_str()));
    }
    w.write_event(Event::Empty(e)).map_err(io_err)?;
    Ok(())
}

fn write_segment_template(w: &mut Writer<Vec<u8>>, st: &SegmentTemplate) -> Result<(), MpdError> {
    let mut e = BytesStart::new("SegmentTemplate");
    write_base_info(w, &mut e, &st.multi.base)?;
    if let Some(v) = st.multi.duration {
        e.push_attribute(("duration", v.to_string().as_str()));
    }
    if let Some(v) = st.multi.start_number {
        e.push_attribute(("startNumber", v.to_string().as_str()));
    }
    if let Some(v) = st.multi.end_number {
        e.push_attribute(("endNumber", v.to_string().as_str()));
    }
    write_multi_extras(&mut e, &st.multi);
    if let Some(v) = &st.initialization {
        e.push_attribute(("initialization", v.as_str()));
    }
    if let Some(v) = &st.media {
        e.push_attribute(("media", v.as_str()));
    }
    if let Some(v) = &st.index {
        e.push_attribute(("index", v.as_str()));
    }
    if let Some(v) = &st.bitstream_switching {
        e.push_attribute(("bitstreamSwitching", v.as_str()));
    }
    if let Some(v) = st.multi.base.availability_time_offset {
        e.push_attribute(("availabilityTimeOffset", format_xs_double(v).as_str()));
    }
    if let Some(v) = st.multi.base.availability_time_complete {
        e.push_attribute(("availabilityTimeComplete", if v { "true" } else { "false" }));
    }
    let has_children = st.multi.base.initialization.is_some()
        || st.multi.base.representation_index.is_some()
        || st.multi.timeline.is_some()
        || st.multi.bitstream_switching.is_some();
    if !has_children {
        w.write_event(Event::Empty(e)).map_err(io_err)?;
        return Ok(());
    }
    w.write_event(Event::Start(e)).map_err(io_err)?;
    if let Some(u) = &st.multi.base.initialization {
        write_url_type(w, "Initialization", u)?;
    }
    if let Some(u) = &st.multi.base.representation_index {
        write_url_type(w, "RepresentationIndex", u)?;
    }
    if let Some(t) = &st.multi.timeline {
        write_timeline(w, t)?;
    }
    if let Some(u) = &st.multi.bitstream_switching {
        write_url_type(w, "BitstreamSwitching", u)?;
    }
    w.write_event(Event::End(BytesEnd::new("SegmentTemplate")))
        .map_err(io_err)?;
    Ok(())
}

fn write_segment_layer(w: &mut Writer<Vec<u8>>, layer: &SegmentLayer) -> Result<(), MpdError> {
    if let Some(b) = &layer.base {
        write_segment_base(w, b)?;
    }
    if let Some(l) = &layer.list {
        write_segment_list(w, l)?;
    }
    if let Some(t) = &layer.template {
        write_segment_template(w, t)?;
    }
    Ok(())
}

fn write_descriptor(w: &mut Writer<Vec<u8>>, name: &str, d: &Descriptor) -> Result<(), MpdError> {
    let mut e = BytesStart::new(name);
    e.push_attribute(("schemeIdUri", d.scheme_id_uri.as_str()));
    if let Some(v) = &d.value {
        e.push_attribute(("value", v.as_str()));
    }
    if let Some(v) = &d.id {
        e.push_attribute(("id", v.as_str()));
    }
    if let Some(v) = &d.default_kid {
        e.push_attribute(("cenc:default_KID", v.as_str()));
    }
    if name == "InbandEventStream" {
        if let Some(v) = d.timescale {
            e.push_attribute(("timescale", v.get().to_string().as_str()));
        }
        if let Some(v) = d.presentation_time_offset {
            e.push_attribute(("presentationTimeOffset", v.to_string().as_str()));
        }
    }
    let has_children = d.url_query.is_some()
        || d.pssh.is_some()
        || !d.request_params.is_empty()
        || d.sup_video_info.is_some();
    if has_children {
        w.write_event(Event::Start(e)).map_err(io_err)?;
        for param in &d.request_params {
            let name = if param.header.is_some() {
                "urlparam16:ExtHttpHeaderInfo"
            } else {
                "urlparam16:ExtUrlQueryInfo"
            };
            let mut pe = BytesStart::new(name);
            if param.query.use_mpd_url_query {
                pe.push_attribute(("useMPDUrlQuery", "true"));
            }
            push_query_attrs(&mut pe, &param.query);
            if let Some(v) = &param.include_in_requests {
                pe.push_attribute(("includeInRequests", v.as_str()));
            }
            if let Some(v) = &param.header_param_source {
                pe.push_attribute(("headerParamSource", v.as_str()));
            }
            if let Some(v) = param.same_origin_only {
                pe.push_attribute(("sameOriginOnly", if v { "true" } else { "false" }));
            }
            w.write_event(Event::Empty(pe)).map_err(io_err)?;
        }
        if let Some(p) = &d.pssh {
            w.write_event(Event::Start(BytesStart::new("cenc:pssh")))
                .map_err(io_err)?;
            w.write_event(Event::Text(BytesText::new(p)))
                .map_err(io_err)?;
            w.write_event(Event::End(BytesEnd::new("cenc:pssh")))
                .map_err(io_err)?;
        }
        if let Some(q) = &d.url_query {
            let mut qe = BytesStart::new("urlparam:UrlQueryInfo");
            qe.push_attribute((
                "useMPDUrlQuery",
                if q.use_mpd_url_query { "true" } else { "false" },
            ));
            push_query_attrs(&mut qe, q);
            w.write_event(Event::Empty(qe)).map_err(io_err)?;
        }
        if let Some(sv) = &d.sup_video_info {
            let mut se = BytesStart::new("SupVideoInfo");
            if let Some(v) = &sv.processing_info {
                se.push_attribute(("processingInfo", v.as_str()));
            }
            w.write_event(Event::Empty(se)).map_err(io_err)?;
        }
        w.write_event(Event::End(BytesEnd::new(name)))
            .map_err(io_err)?;
    } else {
        w.write_event(Event::Empty(e)).map_err(io_err)?;
    }
    Ok(())
}

fn push_query_attrs(e: &mut BytesStart<'_>, q: &UrlQueryInfo) {
    if let Some(v) = &q.query_string {
        e.push_attribute(("queryString", v.as_str()));
    }
    if let Some(v) = &q.query_template {
        e.push_attribute(("queryTemplate", v.as_str()));
    }
}

fn write_request_param(w: &mut Writer<Vec<u8>>, r: &RequestParam) -> Result<(), MpdError> {
    let mut e = BytesStart::new("RequestParam");
    if let Some(x) = &r.xlink {
        write_xlink_attrs(&mut e, x);
    }
    if r.query.use_mpd_url_query {
        e.push_attribute(("useMPDUrlQuery", "true"));
    }
    push_query_attrs(&mut e, &r.query);
    if let Some(v) = &r.include_in_requests {
        e.push_attribute(("includeInRequests", v.as_str()));
    }
    if let Some(v) = &r.header_param_source {
        e.push_attribute(("headerParamSource", v.as_str()));
    }
    if let Some(v) = r.same_origin_only {
        e.push_attribute(("sameOriginOnly", if v { "true" } else { "false" }));
    }
    if let Some(v) = &r.header {
        e.push_attribute(("header", v.as_str()));
    }
    w.write_event(Event::Empty(e)).map_err(io_err)
}

fn write_xlink_attrs(e: &mut BytesStart<'_>, x: &Xlink) {
    e.push_attribute(("xlink:href", x.href.as_str()));
    if x.actuate != Actuate::OnRequest {
        e.push_attribute(("xlink:actuate", x.actuate.name()));
    }
}

fn write_period(w: &mut Writer<Vec<u8>>, p: &Period) -> Result<(), MpdError> {
    let mut e = BytesStart::new("Period");
    if let Some(v) = &p.id {
        e.push_attribute(("id", v.as_str()));
    }
    if let Some(v) = p.start {
        e.push_attribute(("start", xs_duration(v).as_str()));
    }
    if let Some(v) = p.duration {
        e.push_attribute(("duration", xs_duration(v).as_str()));
    }
    if let Some(v) = p.min_buffer_time {
        e.push_attribute(("minBufferTime", xs_duration(v).as_str()));
    }
    if p.bitstream_switching {
        e.push_attribute(("bitstreamSwitching", "true"));
    }
    if let Some(x) = &p.xlink {
        write_xlink_attrs(&mut e, x);
    }
    w.write_event(Event::Start(e)).map_err(io_err)?;
    if let Some(im) = &p.imported_mpd {
        let mut ie = BytesStart::new("ImportedMPD");
        if let Some(v) = im.earliest_resolution_time_offset {
            ie.push_attribute(("earliestResolutionTimeOffset", format_xs_double(v).as_str()));
        }
        w.write_event(Event::Start(ie)).map_err(io_err)?;
        w.write_event(Event::Text(BytesText::new(&im.url)))
            .map_err(io_err)?;
        w.write_event(Event::End(BytesEnd::new("ImportedMPD")))
            .map_err(io_err)?;
    }
    for b in &p.base_urls {
        write_base_url(w, b)?;
    }
    for rp in &p.request_params {
        write_request_param(w, rp)?;
    }
    write_segment_layer(w, &p.segment)?;
    if let Some(d) = &p.asset_identifier {
        write_descriptor(w, "AssetIdentifier", d)?;
    }
    for es in &p.event_streams {
        write_event_stream(w, es)?;
    }
    for sd in &p.service_descriptions {
        write_service_description(w, sd)?;
    }
    for a in &p.adaptation_sets {
        write_adaptation_set(w, a)?;
    }
    for d in &p.essential_properties {
        write_descriptor(w, "EssentialProperty", d)?;
    }
    for d in &p.supplemental_properties {
        write_descriptor(w, "SupplementalProperty", d)?;
    }
    for pre in &p.preselections {
        write_preselection(w, pre)?;
    }
    w.write_event(Event::End(BytesEnd::new("Period")))
        .map_err(io_err)?;
    Ok(())
}

fn write_adaptation_set(w: &mut Writer<Vec<u8>>, a: &AdaptationSet) -> Result<(), MpdError> {
    let mut e = BytesStart::new("AdaptationSet");
    if let Some(v) = a.id {
        e.push_attribute(("id", v.to_string().as_str()));
    }
    if let Some(v) = &a.content_type {
        e.push_attribute(("contentType", v.as_str()));
    }
    if let Some(v) = &a.common.mime_type {
        e.push_attribute(("mimeType", v.as_str()));
    }
    if let Some(v) = a.common.max_playout_rate {
        e.push_attribute(("maxPlayoutRate", format_xs_double(v).as_str()));
    }
    if let Some(v) = a.common.coding_dependency {
        e.push_attribute(("codingDependency", if v { "true" } else { "false" }));
    }
    if a.segment_alignment {
        e.push_attribute(("segmentAlignment", "true"));
    }
    if let Some(v) = a.start_with_sap {
        e.push_attribute(("startWithSAP", v.to_string().as_str()));
    }
    if let Some(v) = &a.par {
        e.push_attribute(("par", v.as_str()));
    }
    for (name, value) in [
        ("minBandwidth", a.min_bandwidth),
        ("maxBandwidth", a.max_bandwidth),
        ("minWidth", a.min_width),
        ("maxWidth", a.max_width),
        ("minHeight", a.min_height),
        ("maxHeight", a.max_height),
    ] {
        if let Some(v) = value {
            e.push_attribute((name, v.to_string().as_str()));
        }
    }
    for (name, value) in [
        ("minFrameRate", &a.min_frame_rate),
        ("maxFrameRate", &a.max_frame_rate),
    ] {
        if let Some(v) = value {
            e.push_attribute((name, v.as_str()));
        }
    }
    if a.subsegment_alignment {
        e.push_attribute(("subsegmentAlignment", "true"));
    }
    if let Some(v) = a.subsegment_starts_with_sap {
        e.push_attribute(("subsegmentStartsWithSAP", v.to_string().as_str()));
    }
    if let Some(v) = a.selection_priority {
        e.push_attribute(("selectionPriority", v.to_string().as_str()));
    }
    if let Some(v) = &a.lang {
        e.push_attribute(("lang", v.as_str()));
    }
    if let Some(v) = a.group {
        e.push_attribute(("group", v.to_string().as_str()));
    }
    if let Some(v) = a.bitstream_switching {
        e.push_attribute(("bitstreamSwitching", if v { "true" } else { "false" }));
    }
    if let Some(v) = &a.common.profiles {
        e.push_attribute(("profiles", v.as_str()));
    }
    if let Some(v) = a.common.width {
        e.push_attribute(("width", v.to_string().as_str()));
    }
    if let Some(v) = a.common.height {
        e.push_attribute(("height", v.to_string().as_str()));
    }
    if let Some(v) = &a.common.sar {
        e.push_attribute(("sar", v.as_str()));
    }
    if let Some(v) = &a.common.frame_rate {
        e.push_attribute(("frameRate", v.as_str()));
    }
    if let Some(v) = &a.common.audio_sampling_rate {
        e.push_attribute(("audioSamplingRate", v.as_str()));
    }
    if let Some(v) = &a.common.codecs {
        e.push_attribute(("codecs", v.as_str()));
    }
    if let Some(x) = &a.xlink {
        write_xlink_attrs(&mut e, x);
    }

    w.write_event(Event::Start(e)).map_err(io_err)?;
    for d in &a.audio_channel_configurations {
        write_descriptor(w, "AudioChannelConfiguration", d)?;
    }
    for d in &a.content_protections {
        write_descriptor(w, "ContentProtection", d)?;
    }
    for d in &a.essential_properties {
        write_descriptor(w, "EssentialProperty", d)?;
    }
    for d in &a.supplemental_properties {
        write_descriptor(w, "SupplementalProperty", d)?;
    }
    for d in &a.inband_event_streams {
        write_descriptor(w, "InbandEventStream", d)?;
    }
    for l in &a.labels {
        write_label(w, "Label", l)?;
    }
    for p in &a.producer_reference_times {
        write_producer_reference_time(w, p)?;
    }
    for r in &a.resyncs {
        write_resync(w, r)?;
    }
    write_segment_sequence_properties(w, &a.segment_sequence_properties)?;
    for d in &a.accessibilities {
        write_descriptor(w, "Accessibility", d)?;
    }
    for d in &a.roles {
        write_descriptor(w, "Role", d)?;
    }
    for b in &a.base_urls {
        write_base_url(w, b)?;
    }
    for rp in &a.request_params {
        write_request_param(w, rp)?;
    }
    write_segment_layer(w, &a.segment)?;
    for r in &a.representations {
        write_representation(w, r)?;
    }

    w.write_event(Event::End(BytesEnd::new("AdaptationSet")))
        .map_err(io_err)?;
    Ok(())
}

fn write_representation(w: &mut Writer<Vec<u8>>, r: &Representation) -> Result<(), MpdError> {
    let mut e = BytesStart::new("Representation");
    e.push_attribute(("id", r.id.as_str()));
    if let Some(v) = &r.common.mime_type {
        e.push_attribute(("mimeType", v.as_str()));
    }
    if let Some(v) = &r.common.codecs {
        e.push_attribute(("codecs", v.as_str()));
    }
    e.push_attribute(("bandwidth", r.bandwidth.to_string().as_str()));
    if let Some(v) = r.common.width {
        e.push_attribute(("width", v.to_string().as_str()));
    }
    if let Some(v) = r.common.height {
        e.push_attribute(("height", v.to_string().as_str()));
    }
    if let Some(v) = &r.common.frame_rate {
        e.push_attribute(("frameRate", v.as_str()));
    }
    if let Some(v) = &r.common.sar {
        e.push_attribute(("sar", v.as_str()));
    }
    if let Some(v) = &r.common.audio_sampling_rate {
        e.push_attribute(("audioSamplingRate", v.as_str()));
    }
    if let Some(v) = r.quality_ranking {
        e.push_attribute(("qualityRanking", v.to_string().as_str()));
    }
    if !r.dependency_ids.is_empty() {
        e.push_attribute(("dependencyId", r.dependency_ids.join(" ").as_str()));
    }
    if let Some(v) = &r.common.profiles {
        e.push_attribute(("profiles", v.as_str()));
    }
    if let Some(v) = r.common.max_playout_rate {
        e.push_attribute(("maxPlayoutRate", format_xs_double(v).as_str()));
    }
    if let Some(v) = r.common.coding_dependency {
        e.push_attribute(("codingDependency", if v { "true" } else { "false" }));
    }

    w.write_event(Event::Start(e)).map_err(io_err)?;
    for d in &r.audio_channel_configurations {
        write_descriptor(w, "AudioChannelConfiguration", d)?;
    }
    for d in &r.content_protections {
        write_descriptor(w, "ContentProtection", d)?;
    }
    for d in &r.essential_properties {
        write_descriptor(w, "EssentialProperty", d)?;
    }
    for d in &r.supplemental_properties {
        write_descriptor(w, "SupplementalProperty", d)?;
    }
    for d in &r.inband_event_streams {
        write_descriptor(w, "InbandEventStream", d)?;
    }
    for p in &r.producer_reference_times {
        write_producer_reference_time(w, p)?;
    }
    for rs in &r.resyncs {
        write_resync(w, rs)?;
    }
    write_segment_sequence_properties(w, &r.segment_sequence_properties)?;
    for b in &r.base_urls {
        write_base_url(w, b)?;
    }
    for rp in &r.request_params {
        write_request_param(w, rp)?;
    }
    write_segment_layer(w, &r.segment)?;

    w.write_event(Event::End(BytesEnd::new("Representation")))
        .map_err(io_err)?;
    Ok(())
}

#[cfg(test)]
mod prefix_tests {
    use super::*;

    #[test]
    fn the_predeclared_xml_prefix_needs_no_declaration() {
        let mut found = Prefixes::default();
        found.note("xml:lang").expect("xml is bound by definition");
        assert_eq!(found, Prefixes::default());
        assert!(found.note("bogus:attr").is_err());
    }
}
