#[cfg(test)]
mod ingest_config_presets {
    use crate::ingress::*;
    use broadcast_core::Profile;

    fn handshake() -> HandshakePolicy {
        HandshakePolicy::establish_by(stage::Instant::from_millis(5))
    }

    #[test]
    fn every_field_is_its_named_constant() {
        let expected = [
            (Profile::Embedded, INGEST_MAX_PROGRAMS_EMBEDDED),
            (Profile::Device, INGEST_MAX_PROGRAMS_DEVICE),
            (Profile::Server, INGEST_MAX_PROGRAMS_SERVER),
            (Profile::Headend, INGEST_MAX_PROGRAMS_HEADEND),
        ];
        for (p, max_programs) in expected {
            let config = IngestConfig::for_profile(p, handshake());
            assert_eq!(config.max_programs, max_programs, "{p}");
            assert_eq!(config.handshake, handshake(), "{p}");
            assert_eq!(
                config.trunk,
                TrunkConfig::new(crate::trunk::TrunkLimits::for_profile(p)),
                "{p}"
            );
        }
    }

    #[test]
    fn capacities_grow_with_the_profile() {
        let v = Profile::ALL.map(|p| IngestConfig::for_profile(p, handshake()).max_programs);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "max_programs: {v:?}");
        assert_eq!(v[0], NonZeroUsize::MIN, "Embedded is one program");
    }

    #[test]
    fn each_setter_changes_only_its_field() {
        let base = IngestConfig::for_profile(Profile::Server, handshake());
        let other = HandshakePolicy::establish_by(stage::Instant::from_millis(9));
        let changed = base.with_handshake(other);
        assert_eq!(changed.handshake, other);
        assert_eq!(
            (changed.trunk, changed.max_programs),
            (base.trunk, base.max_programs)
        );

        let trunk = TrunkConfig::new(crate::trunk::TrunkLimits::for_profile(Profile::Embedded));
        let changed = base.with_trunk(trunk);
        assert_eq!(changed.trunk, trunk);
        assert_eq!(
            (changed.handshake, changed.max_programs),
            (base.handshake, base.max_programs)
        );

        let changed = base.with_max_programs(NonZeroUsize::MIN);
        assert_eq!(changed.max_programs, NonZeroUsize::MIN);
        assert_eq!(
            (changed.handshake, changed.trunk),
            (base.handshake, base.trunk)
        );
    }
}
