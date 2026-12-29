//! Interface scoping + the message_type / parameter_type / error_status value
//! registries for the two implemented SimulCrypt interfaces.
//!
//! ETSI TS 103 197 V1.5.1 — Table 2 (protocol_version, §4.4.1 p. 27),
//! Table 3 (message_type, §4.4.1 pp. 27-28), Table 5/6 (ECMG⇔SCS parameter /
//! error, §5.2/§5.6) and Table 7/8 (EMMG/PDG⇔MUX parameter / error,
//! §6.2.2/§6.2.6), and Table 36 (C(P)SIG⇔(P)SIG parameter / §8).
//!
//! The `message_type` numeric space is **interface-scoped**: the same 16-bit
//! value means different things on different interfaces (and on the wire the
//! interface is fixed by which TCP connection the message arrived on — this
//! crate takes it as the [`Interface`] hint to [`crate::SimulcryptMessage::parse_on`]).

/// The SimulCrypt connection-oriented interface a message belongs to.
///
/// Only the two head-end CA interfaces + C(P)SIG⇔(P)SIG are implemented; the
/// remaining TS 103 197 interfaces (EIS⇔SCS, (P)SIG⇔MUX, ACG⇔EIS,
/// SIMCOMP⇔MUXCONFIG) share the same framing but are not modelled here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Interface {
    /// ECMG ⇔ SCS (TS 103 197 clause 5).
    EcmgScs,
    /// EMMG/PDG ⇔ MUX (TS 103 197 clause 6).
    EmmgPdgMux,
    /// C(P)SIG ⇔ (P)SIG (TS 103 197 clause 8).
    CpSigPSig,
}

impl Interface {
    /// The mandated `protocol_version` byte for this interface (Table 2).
    ///
    /// Both implemented interfaces use `0x03` (the `0x05` DVB-H variant of
    /// annex N is not modelled).
    pub const PROTOCOL_VERSION: u8 = 0x03;

    /// `protocol_version` for this interface (Table 2, §4.4.1 p. 27).
    #[must_use]
    pub const fn protocol_version(self) -> u8 {
        match self {
            Self::EcmgScs | Self::EmmgPdgMux | Self::CpSigPSig => Self::PROTOCOL_VERSION,
        }
    }

    /// Label per the project's `name()` convention.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::EcmgScs => "ECMG<->SCS",
            Self::EmmgPdgMux => "EMMG/PDG<->MUX",
            Self::CpSigPSig => "C(P)SIG<->(P)SIG",
        }
    }
}
broadcast_core::impl_spec_display!(Interface);

// ===========================================================================
// message_type — ECMG ⇔ SCS (Table 3 subset, §5)
// ===========================================================================

broadcast_core::spec_enum! {
    /// ECMG⇔SCS `message_type` values (TS 103 197 Table 3, §4.4.1 pp. 27-28).
    ///
    /// `Reserved(u16)` is the catch-all for any value outside the registry
    /// (DVB-reserved or user-defined); it preserves the raw 16-bit value so
    /// `Display`/serialize stay lossless.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum EcmgScsMessageType: u16 {
        /// `0x0001` channel_setup.
        0x0001 => ChannelSetup "channel_setup",
        /// `0x0002` channel_test.
        0x0002 => ChannelTest "channel_test",
        /// `0x0003` channel_status.
        0x0003 => ChannelStatus "channel_status",
        /// `0x0004` channel_close.
        0x0004 => ChannelClose "channel_close",
        /// `0x0005` channel_error.
        0x0005 => ChannelError "channel_error",
        /// `0x0101` stream_setup.
        0x0101 => StreamSetup "stream_setup",
        /// `0x0102` stream_test.
        0x0102 => StreamTest "stream_test",
        /// `0x0103` stream_status.
        0x0103 => StreamStatus "stream_status",
        /// `0x0104` stream_close_request.
        0x0104 => StreamCloseRequest "stream_close_request",
        /// `0x0105` stream_close_response.
        0x0105 => StreamCloseResponse "stream_close_response",
        /// `0x0106` stream_error.
        0x0106 => StreamError "stream_error",
        /// `0x0201` CW_provision.
        0x0201 => CwProvision "CW_provision",
        /// `0x0202` ECM_response.
        0x0202 => EcmResponse "ECM_response",
        _ => Reserved,
    }
}

// ===========================================================================
// message_type — EMMG/PDG ⇔ MUX (Table 3 subset, §6)
// ===========================================================================

broadcast_core::spec_enum! {
    /// EMMG/PDG⇔MUX `message_type` values (TS 103 197 Table 3, §4.4.1 pp. 27-28).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum EmmgMuxMessageType: u16 {
        /// `0x0011` channel_setup.
        0x0011 => ChannelSetup "channel_setup",
        /// `0x0012` channel_test.
        0x0012 => ChannelTest "channel_test",
        /// `0x0013` channel_status.
        0x0013 => ChannelStatus "channel_status",
        /// `0x0014` channel_close.
        0x0014 => ChannelClose "channel_close",
        /// `0x0015` channel_error.
        0x0015 => ChannelError "channel_error",
        /// `0x0111` stream_setup.
        0x0111 => StreamSetup "stream_setup",
        /// `0x0112` stream_test.
        0x0112 => StreamTest "stream_test",
        /// `0x0113` stream_status.
        0x0113 => StreamStatus "stream_status",
        /// `0x0114` stream_close_request.
        0x0114 => StreamCloseRequest "stream_close_request",
        /// `0x0115` stream_close_response.
        0x0115 => StreamCloseResponse "stream_close_response",
        /// `0x0116` stream_error.
        0x0116 => StreamError "stream_error",
        /// `0x0117` stream_BW_request.
        0x0117 => StreamBwRequest "stream_BW_request",
        /// `0x0118` stream_BW_allocation.
        0x0118 => StreamBwAllocation "stream_BW_allocation",
        /// `0x0211` data_provision.
        0x0211 => DataProvision "data_provision",
        _ => Reserved,
    }
}

// ===========================================================================
// message_type — C(P)SIG ⇔ (P)SIG (Table 3 subset, §8)
// ===========================================================================

broadcast_core::spec_enum! {
    /// C(P)SIG⇔(P)SIG `message_type` values (TS 103 197 Table 3, §4.4.1 / §8).
    ///
    /// `Reserved(u16)` is the catch-all for any value outside the registry
    /// (DVB-reserved or user-defined); it preserves the raw 16-bit value so
    /// `Display`/serialize stay lossless.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum CpSigMessageType: u16 {
        /// `0x0301` channel_setup.
        0x0301 => ChannelSetup "channel_setup",
        /// `0x0302` channel_status.
        0x0302 => ChannelStatus "channel_status",
        /// `0x0303` channel_test.
        0x0303 => ChannelTest "channel_test",
        /// `0x0304` channel_close.
        0x0304 => ChannelClose "channel_close",
        /// `0x0305` channel_error.
        0x0305 => ChannelError "channel_error",
        /// `0x0311` stream_setup.
        0x0311 => StreamSetup "stream_setup",
        /// `0x0312` stream_status.
        0x0312 => StreamStatus "stream_status",
        /// `0x0313` stream_test.
        0x0313 => StreamTest "stream_test",
        /// `0x0314` stream_close.
        0x0314 => StreamClose "stream_close",
        /// `0x0315` stream_close_request.
        0x0315 => StreamCloseRequest "stream_close_request",
        /// `0x0316` stream_close_response.
        0x0316 => StreamCloseResponse "stream_close_response",
        /// `0x0317` stream_error.
        0x0317 => StreamError "stream_error",
        /// `0x0318` stream_service_change.
        0x0318 => StreamServiceChange "stream_service_change",
        /// `0x0319` stream_trigger_enable_request.
        0x0319 => StreamTriggerEnableRequest "stream_trigger_enable_request",
        /// `0x031A` stream_trigger_enable_response.
        0x031A => StreamTriggerEnableResponse "stream_trigger_enable_response",
        /// `0x031B` trigger.
        0x031B => Trigger "trigger",
        /// `0x031C` table_request.
        0x031C => TableRequest "table_request",
        /// `0x031D` table_response.
        0x031D => TableResponse "table_response",
        /// `0x031E` descriptor_insert_request.
        0x031E => DescriptorInsertRequest "descriptor_insert_request",
        /// `0x031F` descriptor_insert_response.
        0x031F => DescriptorInsertResponse "descriptor_insert_response",
        /// `0x0320` PID_provision_request.
        0x0320 => PidProvisionRequest "PID_provision_request",
        /// `0x0321` PID_provision_response.
        0x0321 => PidProvisionResponse "PID_provision_response",
        _ => Reserved,
    }
}

/// Interface-tagged `message_type`: decode a raw value once the [`Interface`]
/// is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum MessageType {
    /// An ECMG⇔SCS message_type.
    EcmgScs(EcmgScsMessageType),
    /// An EMMG/PDG⇔MUX message_type.
    EmmgPdgMux(EmmgMuxMessageType),
    /// A C(P)SIG⇔(P)SIG message_type.
    CpSigPSig(CpSigMessageType),
}

impl MessageType {
    /// Decode a raw 16-bit `message_type` for the given interface.
    #[must_use]
    pub const fn from_u16(iface: Interface, v: u16) -> Self {
        match iface {
            Interface::EcmgScs => Self::EcmgScs(EcmgScsMessageType::from_u16(v)),
            Interface::EmmgPdgMux => Self::EmmgPdgMux(EmmgMuxMessageType::from_u16(v)),
            Interface::CpSigPSig => Self::CpSigPSig(CpSigMessageType::from_u16(v)),
        }
    }

    /// The 16-bit wire value.
    #[must_use]
    pub const fn to_u16(self) -> u16 {
        match self {
            Self::EcmgScs(m) => m.to_u16(),
            Self::EmmgPdgMux(m) => m.to_u16(),
            Self::CpSigPSig(m) => m.to_u16(),
        }
    }

    /// The interface this message_type was decoded against.
    #[must_use]
    pub const fn interface(self) -> Interface {
        match self {
            Self::EcmgScs(_) => Interface::EcmgScs,
            Self::EmmgPdgMux(_) => Interface::EmmgPdgMux,
            Self::CpSigPSig(_) => Interface::CpSigPSig,
        }
    }

    /// Label per the project's `name()` convention.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::EcmgScs(m) => m.name(),
            Self::EmmgPdgMux(m) => m.name(),
            Self::CpSigPSig(m) => m.name(),
        }
    }
}
broadcast_core::impl_spec_display!(MessageType);

// ===========================================================================
// parameter_type — ECMG ⇔ SCS (Table 5, §5.2 p. 31)
// ===========================================================================

broadcast_core::spec_enum! {
    /// ECMG⇔SCS `parameter_type` values (TS 103 197 Table 5, §5.2 p. 31).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum EcmgScsParameterType: u16 {
        /// `0x0001` Super_CAS_id (uimsbf, 4 bytes).
        0x0001 => SuperCasId "Super_CAS_id",
        /// `0x0002` section_TSpkt_flag (uimsbf, 1 byte).
        0x0002 => SectionTspktFlag "section_TSpkt_flag",
        /// `0x0003` delay_start (tcimsbf/ms, 2 bytes).
        0x0003 => DelayStart "delay_start",
        /// `0x0004` delay_stop (tcimsbf/ms, 2 bytes).
        0x0004 => DelayStop "delay_stop",
        /// `0x0005` transition_delay_start (tcimsbf/ms, 2 bytes).
        0x0005 => TransitionDelayStart "transition_delay_start",
        /// `0x0006` transition_delay_stop (tcimsbf/ms, 2 bytes).
        0x0006 => TransitionDelayStop "transition_delay_stop",
        /// `0x0007` ECM_rep_period (uimsbf/ms, 2 bytes).
        0x0007 => EcmRepPeriod "ECM_rep_period",
        /// `0x0008` max_streams (uimsbf, 2 bytes).
        0x0008 => MaxStreams "max_streams",
        /// `0x0009` min_CP_duration (uimsbf/n×100ms, 2 bytes).
        0x0009 => MinCpDuration "min_CP_duration",
        /// `0x000A` lead_CW (uimsbf, 1 byte).
        0x000A => LeadCw "lead_CW",
        /// `0x000B` CW_per_msg (uimsbf, 1 byte).
        0x000B => CwPerMsg "CW_per_msg",
        /// `0x000C` max_comp_time (uimsbf/ms, 2 bytes).
        0x000C => MaxCompTime "max_comp_time",
        /// `0x000D` access_criteria (user defined, variable).
        0x000D => AccessCriteria "access_criteria",
        /// `0x000E` ECM_channel_id (uimsbf, 2 bytes).
        0x000E => EcmChannelId "ECM_channel_id",
        /// `0x000F` ECM_stream_id (uimsbf, 2 bytes).
        0x000F => EcmStreamId "ECM_stream_id",
        /// `0x0010` nominal_CP_duration (uimsbf/n×100ms, 2 bytes).
        0x0010 => NominalCpDuration "nominal_CP_duration",
        /// `0x0011` access_criteria_transfer_mode (Boolean, 1 byte).
        0x0011 => AccessCriteriaTransferMode "access_criteria_transfer_mode",
        /// `0x0012` CP_number (uimsbf, 2 bytes).
        0x0012 => CpNumber "CP_number",
        /// `0x0013` CP_duration (uimsbf/n×100ms, 2 bytes).
        0x0013 => CpDuration "CP_duration",
        /// `0x0014` CP_CW_combination (CP uimsbf 2B + CW variable; compound, opaque CW).
        0x0014 => CpCwCombination "CP_CW_combination",
        /// `0x0015` ECM_datagram (user defined, variable; opaque).
        0x0015 => EcmDatagram "ECM_datagram",
        /// `0x0016` AC_delay_start (tcimsbf/ms, 2 bytes).
        0x0016 => AcDelayStart "AC_delay_start",
        /// `0x0017` AC_delay_stop (tcimsbf/ms, 2 bytes).
        0x0017 => AcDelayStop "AC_delay_stop",
        /// `0x0018` CW_encryption (user defined, variable; opaque).
        0x0018 => CwEncryption "CW_encryption",
        /// `0x0019` ECM_id (uimsbf, 2 bytes).
        0x0019 => EcmId "ECM_id",
        /// `0x7000` error_status (2 bytes; see [`EcmgErrorStatus`]).
        0x7000 => ErrorStatus "error_status",
        /// `0x7001` error_information (user defined, variable).
        0x7001 => ErrorInformation "error_information",
        _ => Reserved,
    }
}

// ===========================================================================
// parameter_type — EMMG/PDG ⇔ MUX (Table 7, §6.2.2 p. 42)
// ===========================================================================

broadcast_core::spec_enum! {
    /// EMMG/PDG⇔MUX `parameter_type` values (TS 103 197 Table 7, §6.2.2 p. 42).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum EmmgMuxParameterType: u16 {
        /// `0x0001` client_id (uimsbf, 4 bytes).
        0x0001 => ClientId "client_id",
        /// `0x0002` section_TSpkt_flag (uimsbf, 1 byte).
        0x0002 => SectionTspktFlag "section_TSpkt_flag",
        /// `0x0003` data_channel_id (uimsbf, 2 bytes).
        0x0003 => DataChannelId "data_channel_id",
        /// `0x0004` data_stream_id (uimsbf, 2 bytes).
        0x0004 => DataStreamId "data_stream_id",
        /// `0x0005` datagram (user defined, variable; opaque).
        0x0005 => Datagram "datagram",
        /// `0x0006` bandwidth (uimsbf/kbit/s, 2 bytes).
        0x0006 => Bandwidth "bandwidth",
        /// `0x0007` data_type (uimsbf, 1 byte; see [`DataType`]).
        0x0007 => DataType "data_type",
        /// `0x0008` data_id (uimsbf, 2 bytes).
        0x0008 => DataId "data_id",
        /// `0x7000` error_status (2 bytes; see [`EmmgErrorStatus`]).
        0x7000 => ErrorStatus "error_status",
        /// `0x7001` error_information (user defined, variable).
        0x7001 => ErrorInformation "error_information",
        _ => Reserved,
    }
}

// ===========================================================================
// parameter_type — C(P)SIG ⇔ (P)SIG (Table 36, §8)
// ===========================================================================

broadcast_core::spec_enum! {
    /// C(P)SIG⇔(P)SIG `parameter_type` values (TS 103 197 Table 36, §8).
    ///
    /// `Reserved(u16)` is the catch-all for any value outside the registry
    /// (DVB-reserved or user-defined); it preserves the raw 16-bit value so
    /// `Display`/serialize stay lossless.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum CpSigParameterType: u16 {
        /// `0x000D` access_criteria (user defined, variable).
        0x000D => AccessCriteria "access_criteria",
        /// `0x0100` bouquet_id (uimsbf, 2 bytes).
        0x0100 => BouquetId "bouquet_id",
        /// `0x0101` CA_descriptor_insertion_mode (uimsbf, 1 byte).
        0x0101 => CaDescriptorInsertionMode "CA_descriptor_insertion_mode",
        /// `0x0102` custom_CA_system_id (uimsbf, 4 bytes).
        0x0102 => CustomCaSystemId "custom_CA_system_id",
        /// `0x0103` custom_channel_id (uimsbf, 2 bytes).
        0x0103 => CustomChannelId "custom_channel_id",
        /// `0x0104` custom_stream_id (uimsbf, 2 bytes).
        0x0104 => CustomStreamId "custom_stream_id",
        /// `0x0105` descriptor (per MPEG/DVB, variable).
        0x0105 => Descriptor "descriptor",
        /// `0x0106` descriptor_insert_status (uimsbf, 1 byte).
        0x0106 => DescriptorInsertStatus "descriptor_insert_status",
        /// `0x0107` duration (uimsbf, 3 bytes).
        0x0107 => Duration "duration",
        /// `0x0108` ECM_related_data (—, variable).
        0x0108 => EcmRelatedData "ECM_related_data",
        /// `0x010B` ES_id (uimsbf, 2 bytes).
        0x010B => EsId "ES_id",
        /// `0x010C` event_id (uimsbf, 2 bytes).
        0x010C => EventId "event_id",
        /// `0x010D` event_related_data (—, variable).
        0x010D => EventRelatedData "event_related_data",
        /// `0x010E` flow_id (uimsbf, 2 bytes).
        0x010E => FlowId "flow_id",
        /// `0x010F` flow_PID (uimsbf, 2 bytes).
        0x010F => FlowPid "flow_PID",
        /// `0x0110` flow_PID_change_related_data (—, 9 bytes).
        0x0110 => FlowPidChangeRelatedData "flow_PID_change_related_data",
        /// `0x0111` flow_super_CAS_id (uimsbf, 4 bytes).
        0x0111 => FlowSuperCasId "flow_super_CAS_id",
        /// `0x0112` flow_type (uimsbf, 1 byte).
        0x0112 => FlowType "flow_type",
        /// `0x0113` insertion_delay (tcimsbf/ms, 2 bytes).
        0x0113 => InsertionDelay "insertion_delay",
        /// `0x0114` insertion_delay_type (uimsbf, 1 byte).
        0x0114 => InsertionDelayType "insertion_delay_type",
        /// `0x0115` last_section_indicator (boolean, 1 byte).
        0x0115 => LastSectionIndicator "last_section_indicator",
        /// `0x0116` location_id (uimsbf, 1 byte).
        0x0116 => LocationId "location_id",
        /// `0x0117` max_comp_time (uimsbf/s, 2 bytes).
        0x0117 => MaxCompTime "max_comp_time",
        /// `0x0118` max_streams (uimsbf, 2 bytes).
        0x0118 => MaxStreams "max_streams",
        /// `0x0119` MPEG_section (per MPEG/DVB, variable).
        0x0119 => MpegSection "MPEG_section",
        /// `0x011A` network_id (uimsbf, 2 bytes).
        0x011A => NetworkId "network_id",
        /// `0x011B` original_network_id (uimsbf, 2 bytes).
        0x011B => OriginalNetworkId "original_network_id",
        /// `0x011C` private_data (user-defined, variable).
        0x011C => PrivateData "private_data",
        /// `0x011D` private_data_specifier (uimsbf, 4 bytes).
        0x011D => PrivateDataSpecifier "private_data_specifier",
        /// `0x011E` (P)SIG_type (uimsbf, 1 byte).
        0x011E => PSigType "(P)SIG_type",
        /// `0x011F` segment_number (uimsbf, 1 byte).
        0x011F => SegmentNumber "segment_number",
        /// `0x0120` service_id (uimsbf, 2 bytes).
        0x0120 => ServiceId "service_id",
        /// `0x0121` service_parameters (—, 8 bytes).
        0x0121 => ServiceParameters "service_parameters",
        /// `0x0122` start_time (bslbf, 5 bytes).
        0x0122 => StartTime "start_time",
        /// `0x0123` stream_change_timestamp (bslbf, 5 bytes).
        0x0123 => StreamChangeTimestamp "stream_change_timestamp",
        /// `0x0124` stream_change_type (uimsbf, 1 byte).
        0x0124 => StreamChangeType "stream_change_type",
        /// `0x0125` table_id (uimsbf, 1 byte).
        0x0125 => TableId "table_id",
        /// `0x0126` transaction_id (uimsbf, 2 bytes).
        0x0126 => TransactionId "transaction_id",
        /// `0x0127` transport_stream_id (uimsbf, 2 bytes).
        0x0127 => TransportStreamId "transport_stream_id",
        /// `0x0128` trigger_id (uimsbf, 2 bytes).
        0x0128 => TriggerId "trigger_id",
        /// `0x0129` trigger_list (bslbf, 4 bytes).
        0x0129 => TriggerList "trigger_list",
        /// `0x012A` trigger_type (uimsbf, 4 bytes).
        0x012A => TriggerType "trigger_type",
        /// `0x012B` PD_related_data (—, variable).
        0x012B => PdRelatedData "PD_related_data",
        /// `0x012C` flow_stream_type (uimsbf, 1 byte).
        0x012C => FlowStreamType "flow_stream_type",
        /// `0x7000` error_status (2 bytes).
        0x7000 => ErrorStatus "error_status",
        /// `0x7001` error_information (user defined, variable).
        0x7001 => ErrorInformation "error_information",
        _ => Reserved,
    }
}

/// Interface-tagged `parameter_type`: decode a raw value once the [`Interface`]
/// is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ParameterType {
    /// An ECMG⇔SCS parameter_type.
    EcmgScs(EcmgScsParameterType),
    /// An EMMG/PDG⇔MUX parameter_type.
    EmmgPdgMux(EmmgMuxParameterType),
    /// A C(P)SIG⇔(P)SIG parameter_type.
    CpSigPSig(CpSigParameterType),
}

impl ParameterType {
    /// Decode a raw 16-bit `parameter_type` for the given interface.
    #[must_use]
    pub const fn from_u16(iface: Interface, v: u16) -> Self {
        match iface {
            Interface::EcmgScs => Self::EcmgScs(EcmgScsParameterType::from_u16(v)),
            Interface::EmmgPdgMux => Self::EmmgPdgMux(EmmgMuxParameterType::from_u16(v)),
            Interface::CpSigPSig => Self::CpSigPSig(CpSigParameterType::from_u16(v)),
        }
    }

    /// The 16-bit wire value.
    #[must_use]
    pub const fn to_u16(self) -> u16 {
        match self {
            Self::EcmgScs(p) => p.to_u16(),
            Self::EmmgPdgMux(p) => p.to_u16(),
            Self::CpSigPSig(p) => p.to_u16(),
        }
    }

    /// The interface this parameter_type was decoded against.
    #[must_use]
    pub const fn interface(self) -> Interface {
        match self {
            Self::EcmgScs(_) => Interface::EcmgScs,
            Self::EmmgPdgMux(_) => Interface::EmmgPdgMux,
            Self::CpSigPSig(_) => Interface::CpSigPSig,
        }
    }

    /// Label per the project's `name()` convention.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::EcmgScs(p) => p.name(),
            Self::EmmgPdgMux(p) => p.name(),
            Self::CpSigPSig(p) => p.name(),
        }
    }
}
broadcast_core::impl_spec_display!(ParameterType);

// ===========================================================================
// EMMG/PDG value sub-tables (§6.2.3)
// ===========================================================================

broadcast_core::spec_enum! {
    /// `data_type` values (TS 103 197 §6.2.3 p. 42) — what a `datagram` carries.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum DataType: u8 {
        /// `0x00` EMM.
        0x00 => Emm "EMM",
        /// `0x01` private data.
        0x01 => PrivateData "private data",
        /// `0x02` DVB reserved (ECM).
        0x02 => Ecm "ECM",
        _ => Reserved,
    }
}

broadcast_core::spec_enum! {
    /// `section_TSpkt_flag` values (TS 103 197 §6.2.3 p. 43) — the datagram framing
    /// in `datagram` parameters. (The same flag, with the same meaning, is carried
    /// on the ECMG⇔SCS interface for `ECM_datagram`.)
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum SectionTspktFlag: u8 {
        /// `0x00` EMMs / private datagrams in MPEG-2 section format.
        0x00 => SectionFormat "section_format",
        /// `0x01` MPEG-2 TS packet format (all TS packets 188 bytes).
        0x01 => TsPacketFormat "ts_packet_format",
        /// `0x02` arbitrary-length EMMs/KMMs per IP Datacast SPP (annex N).
        0x02 => ArbitraryLength "arbitrary_length",
        _ => Reserved,
    }
}

// ===========================================================================
// error_status (Table 6 / Table 8)
// ===========================================================================

broadcast_core::spec_enum! {
    /// ECMG⇔SCS `error_status` values (TS 103 197 Table 6, §5.6 p. 39).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum EcmgErrorStatus: u16 {
        /// `0x0001` invalid message.
        0x0001 => InvalidMessage "invalid message",
        /// `0x0002` unsupported protocol version.
        0x0002 => UnsupportedProtocolVersion "unsupported protocol version",
        /// `0x0003` unknown message_type value.
        0x0003 => UnknownMessageType "unknown message_type value",
        /// `0x0004` message too long.
        0x0004 => MessageTooLong "message too long",
        /// `0x0005` unknown Super_CAS_id value.
        0x0005 => UnknownSuperCasId "unknown Super_CAS_id value",
        /// `0x0006` unknown ECM_channel_id value.
        0x0006 => UnknownEcmChannelId "unknown ECM_channel_id value",
        /// `0x0007` unknown ECM_stream_id value.
        0x0007 => UnknownEcmStreamId "unknown ECM_stream_id value",
        /// `0x0008` too many channels on this ECMG.
        0x0008 => TooManyChannels "too many channels on this ECMG",
        /// `0x0009` too many ECM streams on this channel.
        0x0009 => TooManyStreamsOnChannel "too many ECM streams on this channel",
        /// `0x000A` too many ECM streams on this ECMG.
        0x000A => TooManyStreamsOnEcmg "too many ECM streams on this ECMG",
        /// `0x000B` not enough control words to compute ECM.
        0x000B => NotEnoughControlWords "not enough control words to compute ECM",
        /// `0x000C` ECMG out of storage capacity.
        0x000C => OutOfStorage "ECMG out of storage capacity",
        /// `0x000D` ECMG out of computational resources.
        0x000D => OutOfResources "ECMG out of computational resources",
        /// `0x000E` unknown parameter_type value.
        0x000E => UnknownParameterType "unknown parameter_type value",
        /// `0x000F` inconsistent length for DVB parameter.
        0x000F => InconsistentLength "inconsistent length for DVB parameter",
        /// `0x0010` missing mandatory DVB parameter.
        0x0010 => MissingMandatoryParameter "missing mandatory DVB parameter",
        /// `0x0011` invalid value for DVB parameter.
        0x0011 => InvalidParameterValue "invalid value for DVB parameter",
        /// `0x0012` unknown ECM_id value.
        0x0012 => UnknownEcmId "unknown ECM_id value",
        /// `0x0013` ECM_channel_id value already in use.
        0x0013 => EcmChannelIdInUse "ECM_channel_id value already in use",
        /// `0x0014` ECM_stream_id value already in use.
        0x0014 => EcmStreamIdInUse "ECM_stream_id value already in use",
        /// `0x0015` ECM_id value already in use.
        0x0015 => EcmIdInUse "ECM_id value already in use",
        /// `0x7000` unknown error.
        0x7000 => UnknownError "unknown error",
        /// `0x7001` unrecoverable error.
        0x7001 => UnrecoverableError "unrecoverable error",
        _ => Reserved,
    }
}

broadcast_core::spec_enum! {
    /// EMMG/PDG⇔MUX `error_status` values (TS 103 197 Table 8, §6.2.6 p. 47).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum EmmgErrorStatus: u16 {
        /// `0x0001` invalid message.
        0x0001 => InvalidMessage "invalid message",
        /// `0x0002` unsupported protocol version.
        0x0002 => UnsupportedProtocolVersion "unsupported protocol version",
        /// `0x0003` unknown message_type value.
        0x0003 => UnknownMessageType "unknown message_type value",
        /// `0x0004` message too long.
        0x0004 => MessageTooLong "message too long",
        /// `0x0005` unknown data_stream_id value.
        0x0005 => UnknownDataStreamId "unknown data_stream_id value",
        /// `0x0006` unknown data_channel_id value.
        0x0006 => UnknownDataChannelId "unknown data_channel_id value",
        /// `0x0007` too many channels on this MUX.
        0x0007 => TooManyChannels "too many channels on this MUX",
        /// `0x0008` too many data streams on this channel.
        0x0008 => TooManyStreamsOnChannel "too many data streams on this channel",
        /// `0x0009` too many data streams on this MUX.
        0x0009 => TooManyStreamsOnMux "too many data streams on this MUX",
        /// `0x000A` unknown parameter_type.
        0x000A => UnknownParameterType "unknown parameter_type",
        /// `0x000B` inconsistent length for DVB parameter.
        0x000B => InconsistentLength "inconsistent length for DVB parameter",
        /// `0x000C` missing mandatory DVB parameter.
        0x000C => MissingMandatoryParameter "missing mandatory DVB parameter",
        /// `0x000D` invalid value for DVB parameter.
        0x000D => InvalidParameterValue "invalid value for DVB parameter",
        /// `0x000E` unknown client_id value.
        0x000E => UnknownClientId "unknown client_id value",
        /// `0x000F` exceeded bandwidth.
        0x000F => ExceededBandwidth "exceeded bandwidth",
        /// `0x0010` unknown data_id value.
        0x0010 => UnknownDataId "unknown data_id value",
        /// `0x0011` data_channel_id value already in use.
        0x0011 => DataChannelIdInUse "data_channel_id value already in use",
        /// `0x0012` data_stream_id value already in use.
        0x0012 => DataStreamIdInUse "data_stream_id value already in use",
        /// `0x0013` data_id value already in use.
        0x0013 => DataIdInUse "data_id value already in use",
        /// `0x0014` client_id value already in use.
        0x0014 => ClientIdInUse "client_id value already in use",
        /// `0x7000` unknown error.
        0x7000 => UnknownError "unknown error",
        /// `0x7001` unrecoverable error.
        0x7001 => UnrecoverableError "unrecoverable error",
        _ => Reserved,
    }
}

