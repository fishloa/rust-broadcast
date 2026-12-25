//! The Interface-2 receiving entity: request admission, the object store,
//! and the §5.3 status of every answer.
//!
//! DASH-IF Live Media Ingest v1.3
//! (`private/specs-verified/dash/dashif-ingest/dashif-live-media-ingest-v1.3.md`):
//! §5.2 item 1 (POST and PUT carry objects alike), §5.3 items 4-5 (403, 404,
//! 415, 5xx, 400), §7.1.1 item 1 (DELETE: 200 OK, the emptied folder goes
//! too), §7.1.2 items 2, 4, 6-7 and Table 6 (objects stay inside the
//! configured path, a re-sent path overwrites, extension and media type),
//! §7.3.4 (HLS: media before the playlist that names it).
//!
//! The ordering rule of §7.3.4 binds the ingest source, so the receiver does
//! not refuse a playlist that names an object it does not hold yet: it
//! reports the names in [`Stored::missing_references`]. FFmpeg's DASH
//! Interface-2 output sends the MPD before the segments its template names,
//! and §7.2 sets no upload order for DASH, so a DASH manifest is never
//! checked for one.
//!
//! # Paths
//!
//! A stored path and a manifest's reference share one canonical form: each
//! segment percent-decoded and re-encoded the way `url` encodes a path
//! segment. A segment that decodes to nothing, `.`, `..`, or anything holding
//! `/`, `\`, `?`, `#` or a control character is outside the publishing path.
//!
//! # A full store
//!
//! With [`StoreFull::EvictOldestMedia`] the store removes the least recently
//! written object among the media objects no held manifest names and the
//! manifests themselves (never the incoming object or what it names); a
//! removed manifest no longer protects what it named. So a manifest pins its
//! media only while it is newer than what it would displace, a source that
//! restarted under a new path displaces the old session, and the store never
//! locks itself into refusing. An object that cannot fit even after every
//! such removal is refused before anything is removed.
//!
//! # Parsing outside a lock
//!
//! [`ReceiverConfig::prepare`] reads a manifest's references and needs only
//! the configuration; [`Receiver::commit`] updates the store in time
//! proportional to that one manifest. A host that shares the store behind a
//! lock prepares outside it.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use broadcast_core::ParseWith;
use broadcast_core::impl_spec_display;
use broadcast_dash::Mpd;
use broadcast_hls::{MediaPlaylist, PlaylistKind};
use bytes::Bytes;
use http::{Method, StatusCode};

use super::object::{Extension, ObjectRole};

/// The methods a receiving entity answers, for an `Allow` header: PUT and
/// POST (§5.2 item 1), DELETE (§7.1.1 item 1), and GET/HEAD to serve what it
/// holds.
pub const ALLOWED_METHODS: &str = "PUT, POST, DELETE, GET, HEAD";

/// The origin a reference in a stored manifest is resolved against: the
/// reserved `.invalid` top-level domain (RFC 2606 §2), so a reference that
/// names another host never resolves to a stored path.
const RESOLUTION_ORIGIN: &str = "http://receiver.invalid/";

/// Every profile: one object is a segment, a manifest or a key; 64 MiB
/// holds a 10 s 4K segment at 50 Mbit/s.
const RECEIVER_MAX_OBJECT_BYTES: usize = broadcast_core::units::UNIT_BYTES_4K;
/// Embedded: objects held at once.
const RECEIVER_MAX_OBJECTS_EMBEDDED: usize = 256;
/// Device: objects held at once.
const RECEIVER_MAX_OBJECTS_DEVICE: usize = 1024;
/// Server: objects held at once.
const RECEIVER_MAX_OBJECTS_SERVER: usize = 16 << 10;
/// Headend: objects held at once.
const RECEIVER_MAX_OBJECTS_HEADEND: usize = 64 << 10;
/// Embedded: bytes held at once.
const RECEIVER_MAX_STORED_BYTES_EMBEDDED: u64 = 64 << 20;
/// Device: bytes held at once.
const RECEIVER_MAX_STORED_BYTES_DEVICE: u64 = 256 << 20;
/// Server: bytes held at once.
const RECEIVER_MAX_STORED_BYTES_SERVER: u64 = 4 << 30;
/// Headend: bytes held at once.
const RECEIVER_MAX_STORED_BYTES_HEADEND: u64 = 16 << 30;
/// Embedded: uploads in progress at once.
const RECEIVER_MAX_UPLOADS_EMBEDDED: usize = 8;
/// Device: uploads in progress at once.
const RECEIVER_MAX_UPLOADS_DEVICE: usize = 16;
/// Server: uploads in progress at once.
const RECEIVER_MAX_UPLOADS_SERVER: usize = 64;
/// Headend: uploads in progress at once.
const RECEIVER_MAX_UPLOADS_HEADEND: usize = 256;

/// The receiver's bounds: one object, and what the store holds at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ReceiverLimits {
    /// The largest object accepted.
    pub max_object_bytes: usize,
    /// The most objects held at once.
    pub max_objects: usize,
    /// The most bytes held at once.
    pub max_stored_bytes: u64,
    /// The most uploads in progress at once ([`Receiver::begin`]), each
    /// growing to at most [`Self::max_object_bytes`].
    pub max_uploads: usize,
    /// The bounds an HLS playlist is read under, to check its references.
    pub hls: broadcast_hls::limits::Limits,
    /// The bounds a DASH MPD is read under, to find its initialization
    /// segments.
    pub dash: broadcast_dash::limits::Limits,
}

impl ReceiverLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented
    /// constant, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_object_bytes: RECEIVER_MAX_OBJECT_BYTES,
            max_objects: profile.select(
                RECEIVER_MAX_OBJECTS_EMBEDDED,
                RECEIVER_MAX_OBJECTS_DEVICE,
                RECEIVER_MAX_OBJECTS_SERVER,
                RECEIVER_MAX_OBJECTS_HEADEND,
            ),
            max_stored_bytes: profile.select(
                RECEIVER_MAX_STORED_BYTES_EMBEDDED,
                RECEIVER_MAX_STORED_BYTES_DEVICE,
                RECEIVER_MAX_STORED_BYTES_SERVER,
                RECEIVER_MAX_STORED_BYTES_HEADEND,
            ),
            max_uploads: profile.select(
                RECEIVER_MAX_UPLOADS_EMBEDDED,
                RECEIVER_MAX_UPLOADS_DEVICE,
                RECEIVER_MAX_UPLOADS_SERVER,
                RECEIVER_MAX_UPLOADS_HEADEND,
            ),
            hls: broadcast_hls::limits::Limits::for_profile(profile),
            dash: broadcast_dash::limits::Limits::for_profile(profile),
        }
    }

    /// Replace [`Self::max_object_bytes`].
    #[must_use]
    pub const fn with_max_object_bytes(mut self, max_object_bytes: usize) -> Self {
        self.max_object_bytes = max_object_bytes;
        self
    }

    /// Replace [`Self::max_objects`].
    #[must_use]
    pub const fn with_max_objects(mut self, max_objects: usize) -> Self {
        self.max_objects = max_objects;
        self
    }

    /// Replace [`Self::max_stored_bytes`].
    #[must_use]
    pub const fn with_max_stored_bytes(mut self, max_stored_bytes: u64) -> Self {
        self.max_stored_bytes = max_stored_bytes;
        self
    }

    /// Replace [`Self::max_uploads`].
    #[must_use]
    pub const fn with_max_uploads(mut self, max_uploads: usize) -> Self {
        self.max_uploads = max_uploads;
        self
    }

    /// Replace [`Self::hls`].
    #[must_use]
    pub const fn with_hls(mut self, hls: broadcast_hls::limits::Limits) -> Self {
        self.hls = hls;
        self
    }

    /// Replace [`Self::dash`].
    #[must_use]
    pub const fn with_dash(mut self, dash: broadcast_dash::limits::Limits) -> Self {
        self.dash = dash;
        self
    }
}

/// What the store does when an object would take it past
/// [`ReceiverLimits::max_objects`] or [`ReceiverLimits::max_stored_bytes`].
/// §7.1.1 makes the ingest source responsible for deleting what its
/// manifests no longer name; a source that does not needs one of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum StoreFull {
    /// Refuse the object with 507 (§5.3 item 5d).
    Refuse,
    /// Evict the oldest media objects that no stored manifest names
    /// (an HLS segment, map or key URI, or a DASH initialization segment),
    /// and refuse with 507 only when none is left to evict.
    EvictOldestMedia,
}

impl StoreFull {
    /// The lowercase policy label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            StoreFull::Refuse => "refuse",
            StoreFull::EvictOldestMedia => "evict_oldest_media",
        }
    }
}

impl_spec_display!(StoreFull);

/// Why a receiver configuration was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ReceiverConfigError {
    /// The publishing path does not start with `/`, or holds `?`, `#`, an
    /// empty segment or a dot segment.
    #[error("publishing path must be an absolute path without query, empty or dot segments")]
    InvalidPublishingPath,
}

/// A receiving entity's configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ReceiverConfig {
    publishing_path: String,
    limits: ReceiverLimits,
    on_full: StoreFull,
}

impl ReceiverConfig {
    /// A receiver for the objects under `publishing_path` (§7.1.2 item 2),
    /// bounded by `limits`, with `on_full` deciding what a full store does.
    ///
    /// # Errors
    /// [`ReceiverConfigError::InvalidPublishingPath`] for a path that is not
    /// absolute or carries a query, an empty segment or a dot segment.
    pub fn new(
        publishing_path: &str,
        limits: ReceiverLimits,
        on_full: StoreFull,
    ) -> Result<Self, ReceiverConfigError> {
        let trimmed = publishing_path.trim_end_matches('/');
        let publishing_path = if trimmed.is_empty() && publishing_path.starts_with('/') {
            String::new()
        } else {
            canonical_path(trimmed).ok_or(ReceiverConfigError::InvalidPublishingPath)?
        };
        Ok(Self {
            publishing_path,
            limits,
            on_full,
        })
    }

    /// The publishing path, without a trailing `/` (empty for the root).
    #[must_use]
    pub fn publishing_path(&self) -> &str {
        &self.publishing_path
    }

    /// The bounds.
    #[must_use]
    pub fn limits(&self) -> &ReceiverLimits {
        &self.limits
    }

    /// Check `body` against the object bound and read what it names when it
    /// is a manifest, without touching the store.
    ///
    /// # Errors
    /// [`Refusal::ObjectTooLarge`] for a body over the object bound.
    pub fn prepare(&self, ticket: StoreTicket, body: Bytes) -> Result<Prepared, Refusal> {
        check_object_size(&self.limits, body.len() as u64)?;
        let references = match ticket.extension {
            Extension::M3u8 => hls_references(&ticket.path, &body, &self.limits.hls),
            Extension::Mpd => dash_references(&ticket.path, &body, &self.limits.dash),
            _ => Some(Vec::new()),
        };
        Ok(Prepared {
            ticket,
            body,
            references,
        })
    }

    fn canonical_inside(&self, raw: &str) -> Option<String> {
        let path = canonical_path(raw)?;
        let inside = path
            .strip_prefix(self.publishing_path.as_str())
            .is_some_and(|rest| rest.starts_with('/'));
        inside.then_some(path)
    }
}

/// The canonical form of an absolute path, or `None` when a segment is
/// empty, a dot segment, or holds `/`, `\`, `?`, `#` or a control character
/// once percent-decoded.
fn canonical_path(raw: &str) -> Option<String> {
    let rest = raw.strip_prefix('/')?;
    let mut segments: Vec<std::borrow::Cow<'_, str>> = Vec::new();
    for segment in rest.split('/') {
        let decoded = percent_encoding::percent_decode_str(segment)
            .decode_utf8()
            .ok()?;
        let clean = !decoded.is_empty()
            && decoded != "."
            && decoded != ".."
            && !decoded.contains(['/', '\\', '?', '#'])
            && !decoded.chars().any(char::is_control);
        if !clean {
            return None;
        }
        segments.push(decoded);
    }
    let mut url = url::Url::parse(RESOLUTION_ORIGIN).ok()?;
    url.path_segments_mut()
        .ok()?
        .clear()
        .extend(segments.iter().map(AsRef::as_ref));
    Some(url.path().to_owned())
}

fn check_object_size(limits: &ReceiverLimits, length: u64) -> Result<(), Refusal> {
    broadcast_core::len::check_limit(
        length,
        limits.max_object_bytes as u64,
        "interface-2 object bytes",
    )
    .map(drop)
    .map_err(Refusal::ObjectTooLarge)
}

/// The head of one ingest request: what admission decides on before a byte
/// of the body is read.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct RequestHead<'a> {
    /// The request method.
    pub method: &'a Method,
    /// The request path, without query.
    pub path: &'a str,
    /// The `Content-Type`, when the request carries one.
    pub content_type: Option<&'a str>,
    /// The `Content-Length`, when the request declares one.
    pub content_length: Option<u64>,
}

impl<'a> RequestHead<'a> {
    /// A request head with no `Content-Type` and no `Content-Length`.
    #[must_use]
    pub fn new(method: &'a Method, path: &'a str) -> Self {
        Self {
            method,
            path,
            content_type: None,
            content_length: None,
        }
    }

    /// Attach the `Content-Type`.
    #[must_use]
    pub fn with_content_type(mut self, content_type: &'a str) -> Self {
        self.content_type = Some(content_type);
        self
    }

    /// Attach the `Content-Length`.
    #[must_use]
    pub fn with_content_length(mut self, content_length: u64) -> Self {
        self.content_length = Some(content_length);
        self
    }
}

/// Why a request was refused, and the status it is answered with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Refusal {
    /// A method other than PUT, POST, DELETE, GET or HEAD: 405 with
    /// [`ALLOWED_METHODS`].
    #[error("method not allowed")]
    MethodNotAllowed,
    /// The path is outside the publishing path, or carries an empty or dot
    /// segment, a backslash or a control character: 403 (§7.1.2 item 2,
    /// §5.3 item 4).
    #[error("path outside the publishing path (§7.1.2 item 2)")]
    OutsidePublishingPath,
    /// The extension is not one Table 6 or §7.3.1 names: 415 (§5.3 item 5b).
    #[error("file extension not permitted (Table 6)")]
    UnsupportedExtension,
    /// The `Content-Type` is not one permitted with the extension: 415
    /// (§5.3 item 5b).
    #[error("media type not permitted for the extension (Table 6)")]
    ContentTypeMismatch,
    /// The object is larger than [`ReceiverLimits::max_object_bytes`]: 400
    /// (§5.3 item 5e).
    #[error(transparent)]
    ObjectTooLarge(broadcast_core::error::LimitExceeded),
    /// The store cannot make room for the object: 507 (§5.3 item 5d).
    #[error("object store full (§5.3 item 5d)")]
    StoreFull,
    /// A GET or HEAD of a path the store does not hold: 404.
    #[error("object not found")]
    NotFound,
    /// More uploads in progress than [`ReceiverLimits::max_uploads`]: 503
    /// (§5.3 item 5d).
    #[error("too many uploads in progress (§5.3 item 5d)")]
    TooManyUploads,
}

impl Refusal {
    /// The status the request is answered with.
    #[must_use]
    pub fn status(&self) -> StatusCode {
        match self {
            Refusal::MethodNotAllowed => StatusCode::METHOD_NOT_ALLOWED,
            Refusal::OutsidePublishingPath => StatusCode::FORBIDDEN,
            Refusal::UnsupportedExtension | Refusal::ContentTypeMismatch => {
                StatusCode::UNSUPPORTED_MEDIA_TYPE
            }
            Refusal::ObjectTooLarge(_) => StatusCode::BAD_REQUEST,
            Refusal::StoreFull => StatusCode::INSUFFICIENT_STORAGE,
            Refusal::NotFound => StatusCode::NOT_FOUND,
            Refusal::TooManyUploads => StatusCode::SERVICE_UNAVAILABLE,
        }
    }
}

/// An admitted store request, waiting for its body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreTicket {
    path: String,
    extension: Extension,
    content_type: &'static str,
    upload: Option<UploadId>,
}

impl StoreTicket {
    /// The canonical path the object is stored under.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The object's extension.
    #[must_use]
    pub fn extension(&self) -> Extension {
        self.extension
    }
}

/// A body checked and read by [`ReceiverConfig::prepare`], ready for
/// [`Receiver::commit`].
#[derive(Debug, Clone)]
pub struct Prepared {
    ticket: StoreTicket,
    body: Bytes,
    references: Option<Vec<String>>,
}

/// What an admitted request does.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Admission {
    /// PUT or POST: read the body and hand it to [`Receiver::store`].
    Store(StoreTicket),
    /// DELETE: call [`Receiver::delete`].
    Delete {
        /// The canonical path to delete.
        path: String,
    },
    /// GET or HEAD: answer from [`Receiver::fetch`].
    Fetch {
        /// The canonical path to serve.
        path: String,
        /// HEAD: answer without the body.
        head_only: bool,
    },
}

/// One stored object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredObject {
    bytes: Bytes,
    extension: Extension,
    content_type: &'static str,
}

impl StoredObject {
    /// The object's bytes, exactly as received.
    #[must_use]
    pub fn bytes(&self) -> &Bytes {
        &self.bytes
    }

    /// The object's extension.
    #[must_use]
    pub fn extension(&self) -> Extension {
        self.extension
    }

    /// The media type the object is served with: always one this crate
    /// names for its extension ([`Extension::served_type`]), never a
    /// client's text.
    #[must_use]
    pub fn content_type(&self) -> &'static str {
        self.content_type
    }
}

/// The outcome of a stored object.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Stored {
    /// The path held an object before, which this one overwrote (§7.1.2
    /// item 4).
    pub replaced: bool,
    /// The objects [`StoreFull::EvictOldestMedia`] removed to make room, in
    /// eviction order.
    pub evicted: Vec<String>,
    /// For an HLS media playlist: the stored paths it names (segment, map
    /// and key URIs) that the store does not hold, in playlist order. §7.3.4
    /// requires the source to upload them first.
    pub missing_references: Vec<String>,
    /// The object is a manifest the receiver could not read to find what it
    /// names. It is stored all the same, and protects nothing.
    pub manifest_unreadable: bool,
}

impl Stored {
    /// The status the request is answered with: 200 OK.
    #[must_use]
    pub fn status(&self) -> StatusCode {
        StatusCode::OK
    }
}

/// The outcome of a DELETE (§7.1.1 item 1).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Deleted {
    /// The store held the path. A DELETE of an absent path still answers
    /// 200: a source resends after a lost answer (§5.3 items 2-3), and the
    /// content it asked to remove is gone either way.
    pub existed: bool,
    /// The folder that held the last object under it, removed with it
    /// (§7.1.1 item 1b): only the immediate parent, never the publishing
    /// path itself.
    pub folder_removed: Option<String>,
}

impl Deleted {
    /// The status the request is answered with: 200 OK (§7.1.1 item 1a).
    #[must_use]
    pub fn status(&self) -> StatusCode {
        StatusCode::OK
    }
}

/// The identity of one upload in progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UploadId(u64);

#[derive(Debug, Clone)]
struct Upload {
    id: UploadId,
    ticket: StoreTicket,
    pieces: Vec<Bytes>,
    ends: Vec<usize>,
    length: usize,
    finished: Option<Bytes>,
}

impl Upload {
    /// The stored piece holding byte `offset`, from `offset` on: one piece,
    /// so a reader shares the upload's bytes instead of copying them.
    fn piece_at(&self, offset: usize) -> Bytes {
        if let Some(body) = &self.finished {
            return body.slice(offset.min(body.len())..);
        }
        let index = self.ends.partition_point(|&end| end <= offset);
        let Some(piece) = self.pieces.get(index) else {
            return Bytes::new();
        };
        let start = index.checked_sub(1).map_or(0, |before| self.ends[before]);
        piece.slice(offset - start..)
    }
}

/// A reader following one upload ([`Receiver::follow`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FollowCursor {
    upload: UploadId,
    offset: usize,
}

impl FollowCursor {
    /// Follow `upload` from `offset`, typically the bytes a first
    /// [`Receiver::read_at`] returned.
    #[must_use]
    pub fn new(upload: UploadId, offset: usize) -> Self {
        Self { upload, offset }
    }
}

/// What one step of following an upload gives (#4881).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Followed {
    /// The next bytes, shared with the upload.
    Bytes(Bytes),
    /// Nothing new yet; the upload is still arriving.
    Waiting,
    /// The upload completed and every byte was given.
    Done,
    /// The upload was dropped, deleted or replaced by another: the bytes
    /// given so far are not the start of what the path now holds.
    Gone,
}

/// Where a read was served from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReadSource {
    /// A complete object: these are all its bytes from the offset.
    Complete,
    /// Upload `UploadId`, still in progress: more may follow.
    Growing(UploadId),
}

/// The bytes of one read ([`Receiver::read_at`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ReadAt {
    /// The bytes from the offset to what has arrived.
    pub bytes: Bytes,
    /// The media type the object is served with.
    pub content_type: &'static str,
    /// A complete object or an upload in progress.
    pub source: ReadSource,
}

/// Where the search for evictable media under one folder stopped: every
/// media object before `found` (in path order) is known not to be evictable.
#[derive(Debug)]
struct Witness {
    prefix: String,
    found: Option<String>,
    exhausted: bool,
}

/// The folders above a path, nearest first.
fn folders_above(path: &str) -> impl Iterator<Item = &str> {
    let mut rest = path;
    std::iter::from_fn(move || {
        let (folder, _) = rest.rsplit_once('/')?;
        rest = folder;
        Some(folder)
    })
}

#[derive(Debug, Clone)]
struct Entry {
    object: StoredObject,
    seq: u64,
    references: Vec<String>,
    committed_by: Option<UploadId>,
}

/// The receiving entity of one publishing path: it admits requests, holds
/// the objects, and serves them back.
#[derive(Debug, Clone)]
pub struct Receiver {
    config: ReceiverConfig,
    uploads: HashMap<String, Upload>,
    next_upload: u64,
    objects: HashMap<String, Entry>,
    order: BTreeMap<u64, String>,
    media: BTreeSet<String>,
    manifests: HashMap<String, BTreeSet<u64>>,
    next_seq: u64,
    stored_bytes: u64,
    referenced: HashMap<String, usize>,
}

impl Receiver {
    /// An empty store.
    #[must_use]
    pub fn new(config: ReceiverConfig) -> Self {
        Self {
            config,
            uploads: HashMap::new(),
            next_upload: 0,
            objects: HashMap::new(),
            order: BTreeMap::new(),
            media: BTreeSet::new(),
            manifests: HashMap::new(),
            next_seq: 0,
            stored_bytes: 0,
            referenced: HashMap::new(),
        }
    }

    /// The configuration.
    #[must_use]
    pub fn config(&self) -> &ReceiverConfig {
        &self.config
    }

    /// How many objects the store holds.
    #[must_use]
    pub fn len(&self) -> usize {
        self.objects.len()
    }

    /// Whether the store holds nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.objects.is_empty()
    }

    /// The paths the store holds, in no particular order.
    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.objects.keys().map(String::as_str)
    }

    /// How many bytes the store holds.
    #[must_use]
    pub fn stored_bytes(&self) -> u64 {
        self.stored_bytes
    }

    /// Decide a request from its head alone.
    ///
    /// # Errors
    /// The [`Refusal`] to answer with, before any of the body is read.
    pub fn admit(&self, head: &RequestHead<'_>) -> Result<Admission, Refusal> {
        enum Op {
            Store,
            Delete,
            Fetch { head_only: bool },
        }
        let op = match *head.method {
            Method::PUT | Method::POST => Op::Store,
            Method::DELETE => Op::Delete,
            Method::GET => Op::Fetch { head_only: false },
            Method::HEAD => Op::Fetch { head_only: true },
            _ => return Err(Refusal::MethodNotAllowed),
        };
        let path = self
            .config
            .canonical_inside(head.path)
            .ok_or(Refusal::OutsidePublishingPath)?;
        match op {
            Op::Delete => Ok(Admission::Delete { path }),
            Op::Fetch { head_only } => Ok(Admission::Fetch { path, head_only }),
            Op::Store => {
                let extension = Extension::of_path(&path).ok_or(Refusal::UnsupportedExtension)?;
                let content_type = match head.content_type {
                    Some(sent) => extension
                        .served_type(sent)
                        .ok_or(Refusal::ContentTypeMismatch)?,
                    None => extension.default_type(),
                };
                if let Some(length) = head.content_length {
                    check_object_size(&self.config.limits, length)?;
                }
                Ok(Admission::Store(StoreTicket {
                    path,
                    extension,
                    content_type,
                    upload: None,
                }))
            }
        }
    }

    /// Store `body` under the ticket's path: [`ReceiverConfig::prepare`]
    /// then [`Self::commit`].
    ///
    /// # Errors
    /// As those two.
    pub fn store(&mut self, ticket: StoreTicket, body: Bytes) -> Result<Stored, Refusal> {
        let prepared = self.config.prepare(ticket, body)?;
        self.commit(prepared)
    }

    /// Store a prepared object under its path, overwriting what the path
    /// held (§7.1.2 item 4).
    ///
    /// # Errors
    /// [`Refusal::StoreFull`] when the store cannot make room; nothing is
    /// removed then.
    pub fn commit(&mut self, prepared: Prepared) -> Result<Stored, Refusal> {
        let Prepared {
            ticket,
            body,
            references,
        } = prepared;
        let committed_by = ticket.upload;
        if committed_by.is_some()
            && self
                .uploads
                .get(&ticket.path)
                .is_some_and(|u| Some(u.id) == committed_by)
        {
            self.uploads.remove(&ticket.path);
        } else if committed_by.is_some() && !self.uploads.contains_key(&ticket.path) {
            return Err(Refusal::NotFound);
        }
        let manifest_unreadable = references.is_none();
        let references = references.unwrap_or_default();
        let incoming = body.len() as u64;
        let victims = self.plan_room(&ticket.path, incoming, &references)?;
        for victim in &victims {
            self.remove(victim);
        }
        let replaced = self.remove(&ticket.path);
        let missing_references = if ticket.extension == Extension::M3u8 {
            references
                .iter()
                .filter(|r| !self.objects.contains_key(r.as_str()))
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        for reference in &references {
            *self.referenced.entry(reference.clone()).or_default() += 1;
        }
        let seq = self.next_seq;
        self.next_seq += 1;
        self.order.insert(seq, ticket.path.clone());
        self.index(&ticket.path, ticket.extension, seq);
        self.stored_bytes = self.stored_bytes.saturating_add(incoming);
        let object = StoredObject {
            bytes: body,
            extension: ticket.extension,
            content_type: ticket.content_type,
        };
        self.objects.insert(
            ticket.path,
            Entry {
                object,
                seq,
                references,
                committed_by,
            },
        );
        Ok(Stored {
            replaced,
            evicted: victims,
            missing_references,
            manifest_unreadable,
        })
    }

    /// The objects to remove so `incoming` bytes fit under `path`, or
    /// [`Refusal::StoreFull`] when no permitted removal makes room.
    fn plan_room(
        &self,
        path: &str,
        incoming: u64,
        keep: &[String],
    ) -> Result<Vec<String>, Refusal> {
        self.plan_room_counted(path, incoming, keep, &mut 0)
    }

    /// [`Self::plan_room`], adding the candidates it looked at to `work`.
    fn plan_room_counted(
        &self,
        path: &str,
        incoming: u64,
        keep: &[String],
        work: &mut u64,
    ) -> Result<Vec<String>, Refusal> {
        let limits = &self.config.limits;
        let previous = self.objects.get(path).map(|e| e.object.bytes.len() as u64);
        let mut count = self.objects.len() + usize::from(previous.is_none());
        let mut bytes = self
            .stored_bytes
            .saturating_sub(previous.unwrap_or(0))
            .saturating_add(incoming);
        let fits = |count: usize, bytes: u64| {
            count <= limits.max_objects && bytes <= limits.max_stored_bytes
        };
        if fits(count, bytes) {
            return Ok(Vec::new());
        }
        if self.config.on_full == StoreFull::Refuse || incoming > limits.max_stored_bytes {
            return Err(Refusal::StoreFull);
        }
        let keep: HashSet<&str> = keep.iter().map(String::as_str).collect();
        let mut released: HashMap<&str, usize> = HashMap::new();
        if let Some(entry) = self.objects.get(path) {
            for r in &entry.references {
                *released.entry(r.as_str()).or_default() += 1;
            }
        }
        let mut victims: Vec<&String> = Vec::new();
        let chosen: std::cell::RefCell<HashSet<&str>> = std::cell::RefCell::new(HashSet::new());
        let mut witnesses: HashMap<String, Witness> = HashMap::new();
        let mut frontier: u64 = 0;
        let mut ready: BTreeMap<u64, &String> = BTreeMap::new();
        let mut blocked: HashMap<&str, (u64, &String)> = HashMap::new();
        let mut shielded: HashMap<&str, (u64, &String)> = HashMap::new();
        while !fits(count, bytes) {
            let pinned = |candidate: &str, released: &HashMap<&str, usize>| {
                let held = self.referenced.get(candidate).copied().unwrap_or(0);
                held > released.get(candidate).copied().unwrap_or(0)
            };
            let evictable = |candidate: &str, released: &HashMap<&str, usize>| {
                candidate != path
                    && !keep.contains(candidate)
                    && !chosen.borrow().contains(candidate)
                    && self.objects.get(candidate).is_some_and(|e| {
                        e.object.extension.role() == ObjectRole::Manifest
                            || !pinned(candidate, released)
                    })
            };
            let mut victim = None;
            let mut demoted: Vec<(u64, &String)> = Vec::new();
            for (&seq, &candidate) in &ready {
                *work += 1;
                if !evictable(candidate, &released) {
                    continue;
                }
                if self.shields_newer_media(candidate, &mut witnesses, work, &|p| {
                    evictable(p, &released)
                }) {
                    demoted.push((seq, candidate));
                    continue;
                }
                victim = Some((seq, candidate));
                break;
            }
            for (seq, candidate) in demoted {
                ready.remove(&seq);
                if let Some((folder, _)) = candidate.rsplit_once('/') {
                    shielded.insert(folder, (seq, candidate));
                }
            }
            if victim.is_none() {
                for (&seq, candidate) in self.order.range(frontier..) {
                    *work += 1;
                    frontier = seq + 1;
                    let name = candidate.as_str();
                    if name == path || keep.contains(name) || chosen.borrow().contains(name) {
                        continue;
                    }
                    let Some(entry) = self.objects.get(name) else {
                        continue;
                    };
                    if entry.object.extension.role() != ObjectRole::Manifest {
                        if pinned(name, &released) {
                            blocked.insert(name, (seq, candidate));
                        } else {
                            victim = Some((seq, candidate));
                            break;
                        }
                    } else if self.shields_newer_media(name, &mut witnesses, work, &|p| {
                        evictable(p, &released)
                    }) {
                        if let Some((folder, _)) = name.rsplit_once('/') {
                            shielded.insert(folder, (seq, candidate));
                        }
                    } else {
                        victim = Some((seq, candidate));
                        break;
                    }
                }
            }
            let Some((seq, victim)) = victim else {
                return Err(Refusal::StoreFull);
            };
            ready.remove(&seq);
            let victim_is_media = self
                .objects
                .get(victim.as_str())
                .is_some_and(|e| e.object.extension.role() != ObjectRole::Manifest);
            if let Some(entry) = self.objects.get(victim.as_str()) {
                for r in &entry.references {
                    *work += 1;
                    *released.entry(r.as_str()).or_default() += 1;
                    let unpinned = !pinned(r, &released)
                        && self
                            .objects
                            .get(r.as_str())
                            .is_some_and(|e| e.object.extension.role() != ObjectRole::Manifest);
                    if !unpinned {
                        continue;
                    }
                    if let Some((blocked_seq, name)) = blocked.remove(r.as_str()) {
                        ready.insert(blocked_seq, name);
                    }
                    for folder in folders_above(r) {
                        if let Some(w) = witnesses.get_mut(folder) {
                            if w.exhausted {
                                w.exhausted = false;
                                w.found = Some(r.clone());
                            } else if w.found.as_ref().is_some_and(|f| r < f) {
                                w.found = Some(r.clone());
                            }
                        }
                    }
                }
                count -= 1;
                bytes = bytes.saturating_sub(entry.object.bytes.len() as u64);
            }
            chosen.borrow_mut().insert(victim.as_str());
            victims.push(victim);
            if victim_is_media {
                for folder in folders_above(victim) {
                    *work += 1;
                    let Some(&(shield_seq, manifest)) = shielded.get(folder) else {
                        continue;
                    };
                    if !self.shields_newer_media(manifest, &mut witnesses, work, &|p| {
                        evictable(p, &released)
                    }) {
                        shielded.remove(folder);
                        ready.insert(shield_seq, manifest);
                    }
                }
            }
        }
        Ok(victims.into_iter().cloned().collect())
    }

    /// Whether `candidate` is the newest manifest of its folder while
    /// evictable media under that folder is left: such a manifest is the
    /// presentation's current one, and media it does not name (a DASH
    /// template's segments) goes before it.
    ///
    /// `witnesses` remembers, per folder, how far the media under it was
    /// searched. Media only turns evictable when a victim releases the last
    /// reference held to it; the caller moves the witness of its folders back
    /// to it then.
    fn shields_newer_media(
        &self,
        candidate: &str,
        witnesses: &mut HashMap<String, Witness>,
        work: &mut u64,
        evictable: &dyn Fn(&str) -> bool,
    ) -> bool {
        let Some(entry) = self.objects.get(candidate) else {
            return false;
        };
        if entry.object.extension.role() != ObjectRole::Manifest {
            return false;
        }
        let Some((folder, _)) = candidate.rsplit_once('/') else {
            return false;
        };
        let newest = self
            .manifests
            .get(folder)
            .and_then(|seqs| seqs.last())
            .is_none_or(|&seq| seq <= entry.seq);
        if !newest {
            return false;
        }
        if !witnesses.contains_key(folder) {
            witnesses.insert(
                folder.to_owned(),
                Witness {
                    prefix: format!("{folder}/"),
                    found: None,
                    exhausted: false,
                },
            );
        }
        let Some(state) = witnesses.get_mut(folder) else {
            return false;
        };
        if state.exhausted {
            return false;
        }
        let start = state.found.clone().unwrap_or_else(|| state.prefix.clone());
        for p in self.media.range(start..) {
            *work += 1;
            if !p.starts_with(&state.prefix) {
                break;
            }
            if evictable(p) {
                state.found = Some(p.clone());
                return true;
            }
        }
        state.found = None;
        state.exhausted = true;
        false
    }

    /// Remove `path` (§7.1.1 item 1).
    pub fn delete(&mut self, path: &str) -> Deleted {
        let aborted = self.uploads.remove(path).is_some();
        let existed = self.remove(path) || aborted;
        let folder_removed = existed.then(|| self.emptied_folder(path)).flatten();
        Deleted {
            existed,
            folder_removed,
        }
    }

    /// Start an upload whose body arrives in pieces ([`Self::append`]). Until
    /// it finishes, a read of its path ([`Self::read_at`]) is served the
    /// bytes received so far, unless the store holds a complete object there
    /// (#4881). A second upload to the same path replaces the first.
    ///
    /// # Errors
    /// [`Refusal::TooManyUploads`] past [`ReceiverLimits::max_uploads`].
    pub fn begin(&mut self, ticket: StoreTicket) -> Result<UploadId, Refusal> {
        if !self.uploads.contains_key(&ticket.path)
            && self.uploads.len() >= self.config.limits.max_uploads
        {
            return Err(Refusal::TooManyUploads);
        }
        let id = UploadId(self.next_upload);
        self.next_upload += 1;
        let mut ticket = ticket;
        ticket.upload = Some(id);
        self.uploads.insert(
            ticket.path.clone(),
            Upload {
                id,
                ticket,
                pieces: Vec::new(),
                ends: Vec::new(),
                length: 0,
                finished: None,
            },
        );
        Ok(id)
    }

    /// Add `bytes` to upload `id`.
    ///
    /// # Errors
    /// [`Refusal::ObjectTooLarge`] past the object bound (the upload is
    /// dropped), [`Refusal::NotFound`] for an upload that is gone.
    pub fn append(&mut self, id: UploadId, bytes: Bytes) -> Result<(), Refusal> {
        let path = self.upload_path(id).ok_or(Refusal::NotFound)?;
        let limits = self.config.limits;
        let Some(upload) = self.uploads.get_mut(&path) else {
            return Err(Refusal::NotFound);
        };
        let length = upload.length.saturating_add(bytes.len());
        if let Err(refusal) = check_object_size(&limits, length as u64) {
            self.uploads.remove(&path);
            return Err(refusal);
        }
        upload.length = length;
        if !bytes.is_empty() {
            upload.pieces.push(bytes);
            upload.ends.push(length);
        }
        Ok(())
    }

    /// The body of upload `id`, complete, to [`ReceiverConfig::prepare`]
    /// and [`Self::commit`]; readers keep being served it meanwhile.
    ///
    /// # Errors
    /// [`Refusal::NotFound`] for an upload that is gone.
    pub fn finish(&mut self, id: UploadId) -> Result<(StoreTicket, Bytes), Refusal> {
        let path = self.upload_path(id).ok_or(Refusal::NotFound)?;
        let upload = self.uploads.get_mut(&path).ok_or(Refusal::NotFound)?;
        let pieces = std::mem::take(&mut upload.pieces);
        upload.ends = Vec::new();
        let body = match pieces.as_slice() {
            [one] => one.clone(),
            _ => Bytes::from(pieces.concat()),
        };
        upload.finished = Some(body.clone());
        Ok((upload.ticket.clone(), body))
    }

    /// Drop upload `id`: its partial body is never stored, and readers
    /// following it are told it is gone.
    pub fn abort(&mut self, id: UploadId) {
        if let Some(path) = self.upload_path(id) {
            self.uploads.remove(&path);
        }
    }

    fn upload_path(&self, id: UploadId) -> Option<String> {
        self.uploads
            .iter()
            .find(|(_, u)| u.id == id)
            .map(|(p, _)| p.clone())
    }

    /// The bytes of `path` from `offset` on: the complete object when the
    /// store holds one, else an upload in progress (#4881).
    ///
    /// # Errors
    /// [`Refusal::NotFound`] when neither exists.
    pub fn read_at(&self, path: &str, offset: usize) -> Result<ReadAt, Refusal> {
        let canonical = canonical_path(path).ok_or(Refusal::NotFound)?;
        if let Some(entry) = self.objects.get(&canonical) {
            let bytes = &entry.object.bytes;
            return Ok(ReadAt {
                bytes: bytes.slice(offset.min(bytes.len())..),
                content_type: entry.object.content_type,
                source: ReadSource::Complete,
            });
        }
        let upload = self.uploads.get(&canonical).ok_or(Refusal::NotFound)?;
        Ok(ReadAt {
            bytes: upload.piece_at(offset),
            content_type: upload.ticket.content_type,
            source: ReadSource::Growing(upload.id),
        })
    }

    /// The next step of a reader following one upload (#4881): bytes of
    /// that upload, or of the object it committed, and nothing of any other
    /// upload or object at the path.
    pub fn follow(&self, path: &str, cursor: &mut FollowCursor) -> Followed {
        let Some(canonical) = canonical_path(path) else {
            return Followed::Gone;
        };
        if let Some(upload) = self.uploads.get(&canonical)
            && upload.id == cursor.upload
        {
            let bytes = upload.piece_at(cursor.offset);
            if bytes.is_empty() {
                return Followed::Waiting;
            }
            cursor.offset += bytes.len();
            return Followed::Bytes(bytes);
        }
        match self.objects.get(&canonical) {
            Some(entry) if entry.committed_by == Some(cursor.upload) => {
                let body = &entry.object.bytes;
                if cursor.offset >= body.len() {
                    return Followed::Done;
                }
                let bytes = body.slice(cursor.offset..);
                cursor.offset = body.len();
                Followed::Bytes(bytes)
            }
            _ => Followed::Gone,
        }
    }

    /// The object stored under `path`.
    ///
    /// # Errors
    /// [`Refusal::NotFound`] when the store does not hold it.
    pub fn fetch(&self, path: &str) -> Result<&StoredObject, Refusal> {
        let canonical = canonical_path(path).ok_or(Refusal::NotFound)?;
        self.objects
            .get(&canonical)
            .map(|e| &e.object)
            .ok_or(Refusal::NotFound)
    }

    fn index(&mut self, path: &str, extension: Extension, seq: u64) {
        if extension.role() == ObjectRole::Manifest {
            if let Some((folder, _)) = path.rsplit_once('/') {
                self.manifests
                    .entry(folder.to_owned())
                    .or_default()
                    .insert(seq);
            }
        } else {
            self.media.insert(path.to_owned());
        }
    }

    fn unindex(&mut self, path: &str, extension: Extension, seq: u64) {
        if extension.role() == ObjectRole::Manifest {
            if let Some((folder, _)) = path.rsplit_once('/')
                && let Some(seqs) = self.manifests.get_mut(folder)
            {
                seqs.remove(&seq);
                if seqs.is_empty() {
                    self.manifests.remove(folder);
                }
            }
        } else {
            self.media.remove(path);
        }
    }

    fn remove(&mut self, path: &str) -> bool {
        let Some(entry) = self.objects.remove(path) else {
            return false;
        };
        self.order.remove(&entry.seq);
        self.unindex(path, entry.object.extension, entry.seq);
        self.stored_bytes = self
            .stored_bytes
            .saturating_sub(entry.object.bytes.len() as u64);
        for reference in &entry.references {
            if let Some(count) = self.referenced.get_mut(reference) {
                *count -= 1;
                if *count == 0 {
                    self.referenced.remove(reference);
                }
            }
        }
        true
    }

    fn emptied_folder(&self, path: &str) -> Option<String> {
        let (folder, _) = path.rsplit_once('/')?;
        if folder.len() <= self.config.publishing_path.len() {
            return None;
        }
        let prefix = format!("{folder}/");
        let still_used = self.objects.keys().any(|k| k.starts_with(&prefix));
        (!still_used).then(|| folder.to_owned())
    }
}

/// `reference` resolved against the object at `base_path`, as a canonical
/// path of this receiver; `None` for a reference to another host or one
/// holding a backslash or control character.
fn resolve(base_path: &str, reference: &str) -> Option<String> {
    if reference.contains('\\') || reference.chars().any(char::is_control) {
        return None;
    }
    let origin = url::Url::parse(RESOLUTION_ORIGIN).ok()?;
    let base = origin.join(base_path).ok()?;
    let target = base.join(reference).ok()?;
    if target.origin() != origin.origin() {
        return None;
    }
    canonical_path(target.path())
}

/// `reference` joined to `base_path` as a base for further references (a
/// `BaseURL`, which may name a directory); `None` for another host.
fn join_base(base_path: &str, reference: &str) -> Option<String> {
    if reference.contains('\\') || reference.chars().any(char::is_control) {
        return None;
    }
    let origin = url::Url::parse(RESOLUTION_ORIGIN).ok()?;
    let target = origin.join(base_path).ok()?.join(reference).ok()?;
    (target.origin() == origin.origin()).then(|| target.path().to_owned())
}

/// The segment, map and key URIs of an HLS media playlist (§7.3.4: segment,
/// key file, playlist); empty for a multivariant playlist, whose variant
/// playlists §7.3.4 does not order.
fn hls_references(
    path: &str,
    bytes: &[u8],
    limits: &broadcast_hls::limits::Limits,
) -> Option<Vec<String>> {
    let text = std::str::from_utf8(bytes).ok()?;
    if PlaylistKind::of(text) != PlaylistKind::Media {
        return Some(Vec::new());
    }
    let playlist = MediaPlaylist::parse(text, limits).ok()?;
    let mut uris: Vec<String> = Vec::new();
    for segment in &playlist.segments {
        for (_, key) in segment.key_tags() {
            if let Ok(key) = key
                && let Some(uri) = key.uri
            {
                uris.push(uri);
            }
        }
        if let Some(map) = &segment.map {
            uris.push(map.uri.clone());
        }
        uris.push(segment.uri.clone());
    }
    Some(dedup_resolved(path, uris.iter().map(String::as_str)))
}

fn dedup_resolved<'a>(base: &str, uris: impl Iterator<Item = &'a str>) -> Vec<String> {
    first_seen(uris.filter_map(|uri| resolve(base, uri)))
}

/// The items in order of first appearance, one pass.
fn first_seen<T: std::hash::Hash + Eq + Clone>(items: impl Iterator<Item = T>) -> Vec<T> {
    let mut seen: HashSet<T> = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        if seen.insert(item.clone()) {
            out.push(item);
        }
    }
    out
}

/// What a DASH MPD names for each Representation, resolved through its
/// `BaseURL` chain (ISO/IEC 23009-1 §5.6): the `SegmentTemplate@initialization`
/// (§5.3.9.4.4), the `Initialization@sourceURL` of a `SegmentBase` or
/// `SegmentList`, and each `SegmentURL@media`. Media named by a template is
/// not listed: an MPD names it only as a pattern.
fn dash_references(
    path: &str,
    bytes: &[u8],
    limits: &broadcast_dash::limits::Limits,
) -> Option<Vec<String>> {
    let mpd = Mpd::parse_with(bytes, limits).ok()?;
    let mut names: Vec<String> = Vec::new();
    let join = |base: &str, level: &[broadcast_dash::BaseUrl]| match level.first() {
        Some(b) => join_base(base, &b.url).unwrap_or_else(|| base.to_owned()),
        None => base.to_owned(),
    };
    let mpd_base = join(path, &mpd.base_urls);
    for period in &mpd.periods {
        let period_base = join(&mpd_base, &period.base_urls);
        for set in &period.adaptation_sets {
            let set_base = join(&period_base, &set.base_urls);
            for rep in &set.representations {
                let rep_base = join(&set_base, &rep.base_urls);
                let layers = [&rep.segment, &set.segment, &period.segment];
                let template_init = layers.iter().find_map(|l| {
                    l.template
                        .as_ref()
                        .and_then(|t| t.initialization.as_deref())
                });
                if let Some(template) = template_init
                    && let Ok(name) = broadcast_dash::template::substitute(
                        template,
                        &rep.id,
                        None,
                        None,
                        rep.bandwidth,
                    )
                    && let Some(resolved) = resolve(&rep_base, &name)
                {
                    names.push(resolved);
                }
                for layer in layers {
                    let info = layer
                        .base
                        .as_ref()
                        .map(|b| &b.info)
                        .or_else(|| layer.list.as_ref().map(|l| &l.multi.base));
                    if let Some(source) = info
                        .and_then(|i| i.initialization.as_ref())
                        .and_then(|i| i.source_url.as_deref())
                        && let Some(resolved) = resolve(&rep_base, source)
                    {
                        names.push(resolved);
                    }
                    if let Some(list) = &layer.list {
                        for url in &list.urls {
                            if let Some(media) = url.media.as_deref()
                                && let Some(resolved) = resolve(&rep_base, media)
                            {
                                names.push(resolved);
                            }
                        }
                    }
                }
            }
        }
    }
    Some(first_seen(names.into_iter()))
}

#[cfg(test)]
mod tests {
    use super::first_seen;
    use std::cell::Cell;
    use std::hash::{Hash, Hasher};

    thread_local! {
        static COMPARISONS: Cell<usize> = const { Cell::new(0) };
    }

    #[derive(Clone, Debug)]
    struct Counted(u32);

    impl PartialEq for Counted {
        fn eq(&self, other: &Self) -> bool {
            COMPARISONS.with(|c| c.set(c.get() + 1));
            self.0 == other.0
        }
    }

    impl Eq for Counted {}

    impl Hash for Counted {
        fn hash<H: Hasher>(&self, state: &mut H) {
            self.0.hash(state);
        }
    }

    #[test]
    fn first_seen_keeps_order_and_compares_each_item_a_bounded_number_of_times() {
        const DISTINCT: u32 = 4000;
        const REPEATS: u32 = 2;
        const COMPARISONS_PER_ITEM: usize = 4;
        let items = (0..DISTINCT * REPEATS).map(|n| Counted(n % DISTINCT));
        COMPARISONS.with(|c| c.set(0));
        let out = first_seen(items);
        let compared = COMPARISONS.with(Cell::get);
        let kept: Vec<u32> = out.iter().map(|c| c.0).collect();
        assert_eq!(kept, (0..DISTINCT).collect::<Vec<_>>());
        assert!(
            compared <= (DISTINCT * REPEATS) as usize * COMPARISONS_PER_ITEM,
            "{compared} comparisons"
        );
    }
}

#[cfg(test)]
mod eviction_model {
    use super::*;

    struct Item {
        path: String,
        seq: u64,
        manifest: bool,
        bytes: u64,
        refs: Vec<String>,
    }

    fn folder_of(path: &str) -> &str {
        path.rsplit_once('/').map_or("", |(f, _)| f)
    }

    /// The documented rule, written for clarity and recomputed from scratch at
    /// every step: victims are chosen oldest first among the objects that may
    /// go; a media object a stored manifest names stays, an object the
    /// incoming upload names or replaces stays, and the newest manifest of a
    /// folder stays while media that may go is left under that folder.
    fn model(
        items: &[Item],
        path: &str,
        incoming: u64,
        keep: &[String],
        limits: (usize, u64),
        on_full: StoreFull,
    ) -> Result<Vec<String>, ()> {
        let (max_objects, max_bytes) = limits;
        let previous = items.iter().find(|i| i.path == path).map(|i| i.bytes);
        let mut count = items.len() + usize::from(previous.is_none());
        let mut bytes =
            items.iter().map(|i| i.bytes).sum::<u64>() - previous.unwrap_or(0) + incoming;
        let fits = |count: usize, bytes: u64| count <= max_objects && bytes <= max_bytes;
        if fits(count, bytes) {
            return Ok(Vec::new());
        }
        if on_full == StoreFull::Refuse || incoming > max_bytes {
            return Err(());
        }
        let mut by_age: Vec<&Item> = items.iter().collect();
        by_age.sort_by_key(|i| i.seq);
        let mut victims: Vec<String> = Vec::new();
        while !fits(count, bytes) {
            let names = |reference: &str, gone: &dyn Fn(&Item) -> bool| {
                items
                    .iter()
                    .filter(|i| gone(i) && i.refs.iter().any(|r| r == reference))
                    .count()
            };
            let pinned = |candidate: &str| {
                let held = names(candidate, &|_| true);
                let released = names(candidate, &|i| i.path == path || victims.contains(&i.path));
                held > released
            };
            let may_go = |i: &Item| {
                i.path != path
                    && !keep.contains(&i.path)
                    && !victims.contains(&i.path)
                    && (i.manifest || !pinned(&i.path))
            };
            let shields = |i: &Item| {
                i.manifest
                    && !items.iter().any(|o| {
                        o.manifest && folder_of(&o.path) == folder_of(&i.path) && o.seq > i.seq
                    })
                    && items.iter().any(|o| {
                        !o.manifest
                            && o.path.starts_with(&format!("{}/", folder_of(&i.path)))
                            && may_go(o)
                    })
            };
            let Some(victim) = by_age.iter().find(|i| may_go(i) && !shields(i)) else {
                return Err(());
            };
            count -= 1;
            bytes -= victim.bytes;
            victims.push(victim.path.clone());
        }
        Ok(victims)
    }

    struct Lcg(u64);

    impl Lcg {
        fn below(&mut self, n: usize) -> usize {
            const MUL: u64 = 6_364_136_223_846_793_005;
            const ADD: u64 = 1_442_695_040_888_963_407;
            const SHIFT: u32 = 33;
            self.0 = self.0.wrapping_mul(MUL).wrapping_add(ADD);
            ((self.0 >> SHIFT) as usize) % n
        }
    }

    const FOLDERS: [&str; 8] = [
        "/live/a",
        "/live/b",
        "/live/a/n",
        "/live/a/n/x",
        "/live/a/n/y",
        "/live/c/d/e",
        "/live/c",
        "/live/f",
    ];

    fn playlist(refs: &[String]) -> Vec<u8> {
        let mut text = String::from("#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:6\n");
        for r in refs {
            text.push_str(&format!("#EXTINF:6,\n{r}\n"));
        }
        text.into_bytes()
    }

    fn media_path(rng: &mut Lcg) -> String {
        format!(
            "{}/m{}.m4s",
            FOLDERS[rng.below(FOLDERS.len())],
            rng.below(9)
        )
    }

    fn random_store(rng: &mut Lcg) -> Receiver {
        let limits = ReceiverLimits::for_profile(broadcast_core::Profile::Server)
            .with_max_objects(usize::MAX)
            .with_max_stored_bytes(u64::MAX)
            .with_max_object_bytes(1 << 20);
        let config = ReceiverConfig::new("/live", limits, StoreFull::EvictOldestMedia).unwrap();
        let mut rx = Receiver::new(config);
        for _ in 0..4 + rng.below(60) {
            let (path, body) = if rng.below(4) == 0 {
                let refs: Vec<String> = (0..rng.below(6)).map(|_| media_path(rng)).collect();
                let mut unique = Vec::new();
                for r in refs {
                    if !unique.contains(&r) {
                        unique.push(r);
                    }
                }
                let name = format!(
                    "{}/idx{}.m3u8",
                    FOLDERS[rng.below(FOLDERS.len())],
                    rng.below(3)
                );
                (name, playlist(&unique))
            } else {
                (media_path(rng), vec![0u8; 1 + rng.below(40)])
            };
            let Ok(Admission::Store(ticket)) = rx.admit(&RequestHead::new(&Method::PUT, &path))
            else {
                panic!("{path} not admitted");
            };
            rx.store(ticket, Bytes::from(body)).unwrap();
        }
        rx
    }

    #[test]
    fn plan_room_picks_the_victims_of_the_documented_rule_in_its_order() {
        const ROUNDS: usize = 700;
        const SEEDS: u64 = 3;
        let (mut agreed_ok, mut agreed_err, mut with_victims) = (0usize, 0usize, 0usize);
        for seed in 0..SEEDS {
            let mut rng = Lcg(seed);
            for _ in 0..ROUNDS {
                let mut rx = random_store(&mut rng);
                let items: Vec<Item> = rx
                    .objects
                    .iter()
                    .map(|(p, e)| Item {
                        path: p.clone(),
                        seq: e.seq,
                        manifest: e.object.extension.role() == ObjectRole::Manifest,
                        bytes: e.object.bytes.len() as u64,
                        refs: e.references.clone(),
                    })
                    .collect();
                let total: u64 = items.iter().map(|i| i.bytes).sum();
                let max_objects = 2 + rng.below(items.len() + 1);
                let max_bytes = 20 + rng.below(usize::try_from(total).unwrap() + 20) as u64;
                let on_full = if rng.below(8) == 0 {
                    StoreFull::Refuse
                } else {
                    StoreFull::EvictOldestMedia
                };
                rx.config.limits.max_objects = max_objects;
                rx.config.limits.max_stored_bytes = max_bytes;
                rx.config.on_full = on_full;
                let path = if rng.below(3) == 0 {
                    items[rng.below(items.len())].path.clone()
                } else {
                    format!("{}/new.m4s", FOLDERS[rng.below(FOLDERS.len())])
                };
                let incoming = 1 + rng.below(usize::try_from(max_bytes).unwrap() + 10) as u64;
                let keep: Vec<String> = (0..rng.below(6)).map(|_| media_path(&mut rng)).collect();
                let want = model(
                    &items,
                    &path,
                    incoming,
                    &keep,
                    (max_objects, max_bytes),
                    on_full,
                );
                let got = rx.plan_room(&path, incoming, &keep);
                match (&want, &got) {
                    (Ok(w), Ok(g)) => {
                        assert_eq!(w, g, "seed {seed}: {path} {incoming} keep {keep:?}");
                        agreed_ok += 1;
                        with_victims += usize::from(!w.is_empty());
                    }
                    (Err(()), Err(Refusal::StoreFull)) => agreed_err += 1,
                    _ => panic!("seed {seed}: model {want:?}, store {got:?}"),
                }
            }
        }
        assert!(with_victims > ROUNDS, "{with_victims} rounds chose victims");
        assert!(agreed_err > ROUNDS / 10, "{agreed_err} refusals");
        assert!(agreed_ok > agreed_err);
    }
}

#[cfg(test)]
mod eviction_work {
    use super::*;

    const OBJECT_BYTES: usize = 64;
    const WORK_PER_OBJECT: u64 = 8;

    fn store() -> Receiver {
        let limits = ReceiverLimits::for_profile(broadcast_core::Profile::Server)
            .with_max_objects(usize::MAX)
            .with_max_stored_bytes(u64::MAX)
            .with_max_object_bytes(1 << 24);
        Receiver::new(ReceiverConfig::new("/live", limits, StoreFull::EvictOldestMedia).unwrap())
    }

    fn put(rx: &mut Receiver, path: &str, body: Vec<u8>) {
        let Ok(Admission::Store(ticket)) = rx.admit(&RequestHead::new(&Method::PUT, path)) else {
            panic!("{path} not admitted");
        };
        rx.store(ticket, Bytes::from(body)).unwrap();
    }

    fn media(rx: &mut Receiver, path: &str) {
        put(rx, path, vec![0; OBJECT_BYTES]);
    }

    fn playlist(prefix: &str, count: usize) -> Vec<u8> {
        let mut text = String::from("#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:6\n");
        for i in 0..count {
            text.push_str(&format!("#EXTINF:6,\n{prefix}{i}.m4s\n"));
        }
        text.into_bytes()
    }

    /// The candidates `plan_room` looks at for an upload of `incoming` bytes
    /// to a full store, and the number of victims it chose.
    fn work_of(rx: &mut Receiver, path: &str, incoming: usize, keep: &[String]) -> (u64, usize) {
        rx.config.limits.max_objects = usize::MAX;
        rx.config.limits.max_stored_bytes = rx.stored_bytes();
        let mut work = 0;
        let victims = rx
            .plan_room_counted(path, incoming as u64, keep, &mut work)
            .unwrap();
        (work, victims.len())
    }

    fn assert_linear(what: &str, objects: usize, work: u64, victims: usize) {
        println!("{what}: {objects} objects, {victims} victims, {work} candidates looked at");
        assert!(victims > 0, "{what}: nothing was evicted");
        assert!(
            work <= WORK_PER_OBJECT * objects as u64,
            "{what}: {work} candidates for {objects} objects"
        );
    }

    #[test]
    fn a_live_channel_looks_at_a_candidate_or_two_per_put() {
        const SEGMENTS: usize = 4000;
        let mut rx = store();
        for i in 0..SEGMENTS {
            media(&mut rx, &format!("/live/v/seg-{i}.m4s"));
        }
        put(&mut rx, "/live/v/index.m3u8", playlist("seg-", 6));
        let (work, victims) = work_of(&mut rx, "/live/v/seg-new.m4s", OBJECT_BYTES, &[]);
        println!("steady state: {victims} victims, {work} candidates looked at");
        assert_eq!((victims, work <= 2 * WORK_PER_OBJECT), (1, true));
    }

    #[test]
    fn a_playlist_naming_half_the_store_is_linear() {
        const OBJECTS: usize = 4000;
        let mut rx = store();
        for i in 0..OBJECTS {
            media(&mut rx, &format!("/live/v/seg-{i}.m4s"));
        }
        let keep: Vec<String> = (0..OBJECTS / 2)
            .map(|i| format!("/live/v/seg-{i}.m4s"))
            .collect();
        let (work, victims) = work_of(&mut rx, "/live/w/index.m3u8", OBJECT_BYTES, &keep);
        assert_linear("playlist naming half", OBJECTS, work, victims);
    }

    #[test]
    fn one_body_that_needs_every_victim_is_linear() {
        const OBJECTS: usize = 4000;
        let mut rx = store();
        for i in 0..OBJECTS {
            media(&mut rx, &format!("/live/v/seg-{i}.m4s"));
        }
        let (work, victims) = work_of(
            &mut rx,
            "/live/v/big.m4s",
            (OBJECTS - 1) * OBJECT_BYTES,
            &[],
        );
        assert_linear("big body", OBJECTS, work, victims);
    }

    #[test]
    fn a_pinned_front_with_many_victims_is_linear() {
        const HALF: usize = 2000;
        let mut rx = store();
        for i in 0..HALF {
            media(&mut rx, &format!("/live/v/seg-{i}.m4s"));
        }
        for i in 0..HALF {
            media(&mut rx, &format!("/live/v/x-{i}.m4s"));
        }
        put(&mut rx, "/live/w/pin.m3u8", playlist("../v/seg-", HALF));
        let (work, victims) = work_of(&mut rx, "/live/v/big.m4s", (HALF - 10) * OBJECT_BYTES, &[]);
        assert_linear("pinned front", 2 * HALF + 1, work, victims);
    }

    fn folders_store(folders: usize, parent: bool) -> Receiver {
        let mut rx = store();
        if parent {
            put(&mut rx, "/live/p/index.m3u8", playlist("none-", 0));
        }
        for i in 0..folders {
            let base = if parent {
                format!("/live/p/f{i}")
            } else {
                format!("/live/f{i}")
            };
            put(&mut rx, &format!("{base}/index.m3u8"), playlist("none-", 0));
            media(&mut rx, &format!("{base}/seg.m4s"));
        }
        rx
    }

    #[test]
    fn many_folders_each_with_a_manifest_are_linear() {
        const FOLDERS: usize = 2000;
        for share in [2usize, 1] {
            let mut rx = folders_store(FOLDERS, false);
            let incoming = rx.stored_bytes() as usize / share;
            let (work, victims) =
                work_of(&mut rx, "/live/big.m4s", incoming - 3 * OBJECT_BYTES, &[]);
            assert_linear(
                &format!("folders, 1/{share} of the store"),
                2 * FOLDERS,
                work,
                victims,
            );
        }
    }

    #[test]
    fn one_parent_manifest_shielding_many_folders_is_linear() {
        const FOLDERS: usize = 2000;
        for share in [2usize, 1] {
            let mut rx = folders_store(FOLDERS, true);
            let incoming = rx.stored_bytes() as usize / share;
            let (work, victims) =
                work_of(&mut rx, "/live/big.m4s", incoming - 3 * OBJECT_BYTES, &[]);
            assert_linear(
                &format!("nested folders, 1/{share} of the store"),
                2 * FOLDERS + 1,
                work,
                victims,
            );
        }
    }

    #[test]
    fn victims_that_name_objects_do_not_restart_the_search() {
        const PLAYLISTS: usize = 1000;
        const NAMES: usize = 4;
        let mut rx = store();
        for i in 0..PLAYLISTS * NAMES {
            media(&mut rx, &format!("/live/v/seg-{i}.m4s"));
        }
        for i in 0..PLAYLISTS {
            let mut text = String::from("#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:6\n");
            for j in 0..NAMES {
                text.push_str(&format!("#EXTINF:6,\nseg-{}.m4s\n", i * NAMES + j));
            }
            put(&mut rx, &format!("/live/v/p{i}.m3u8"), text.into_bytes());
        }
        let objects = rx.len();
        let (work, victims) = work_of(&mut rx, "/live/v/big.m4s", objects * OBJECT_BYTES / 2, &[]);
        assert_linear("victims with references", objects, work, victims);
    }
}
