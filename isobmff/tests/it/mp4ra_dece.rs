//! DECE Common File Format 2.2 boxes on a real ffmpeg fragmented AVC file
//! carrying the `ccff`/`uvvu` brands, `bloc`, `coin`, `ainf`, and `avcn` and
//! `trik` in each `traf`. GPAC's `MP4Box -diso` decodes `bloc`, `ainf` and
//! `trik` independently; its lines are quoted beside each assertion. `coin`
//! and `avcn` are not known to GPAC or Bento4 and are checked against the
//! 2.2.2 and 2.2.3 syntax byte by byte. Every box is re-serialized byte for
//! byte.

use broadcast_core::{Parse, Serialize};
use isobmff::dece::{
    AssetInformationBox, AvcNalBox, BaseLocationBox, ContentInformationBox, PicType, TrickPlayBox,
};
use isobmff::registered::Brand;

use crate::mp4ra_fixtures::{find, one};

const PATH: &str = "mp4/dece/ffmpeg-dece-boxes.mp4";

fn bytes_of<T: Serialize<Error = isobmff::error::Error>>(value: &T) -> Vec<u8> {
    let mut out = vec![0u8; value.serialized_len()];
    let n = value.serialize_into(&mut out).expect("serialize");
    out.truncate(n);
    out
}

#[test]
fn dece_brands_and_base_location() {
    // MP4Box -diso: <BrandEntry AlternateBrand="ccff"/> <BrandEntry AlternateBrand="uvvu"/>
    //   <BaseLocationBox Size="1036" Type="bloc" Version="0" Flags="0" ...
    //    baseLocation="http://dece.example.com/base"
    //    basePurlLocation="http://dece.example.com/purl">
    let ftyp = one(PATH, b"ftyp");
    let file_type = isobmff::segments::FileTypeBox::parse_box(&ftyp).expect("ftyp");
    let brands: Vec<Brand> = file_type
        .compatible_brands
        .iter()
        .map(|b| Brand::from_fourcc(*b))
        .collect();
    assert!(brands.contains(&Brand::Ccff) && brands.contains(&Brand::Uvvu));
    let raw = one(PATH, b"bloc");
    assert_eq!(raw.len(), 1036);
    let bloc = BaseLocationBox::parse(&raw).expect("bloc");
    assert_eq!(bloc.base_location(), b"http://dece.example.com/base");
    assert_eq!(bloc.base_purl_location(), b"http://dece.example.com/purl");
    assert_eq!(bytes_of(&bloc), raw);
}

#[test]
fn content_and_asset_information() {
    // MP4Box -diso: <AssetInformationBox Size="50" Type="ainf" Version="0" Flags="1"
    //   ... profile_version="36844064" APID="urn:dece:apid:org:example:asset-1">
    let raw = one(PATH, b"ainf");
    let ainf = AssetInformationBox::parse(&raw).expect("ainf");
    assert!(ainf.hidden());
    assert_eq!(ainf.profile_version(), 36_844_064);
    assert_eq!(ainf.apid().value(), b"urn:dece:apid:org:example:asset-1");
    assert_eq!(bytes_of(&ainf), raw);

    // GPAC: <UnknownBox Size="172" Type="coin" ...>; the 2.2.2 fields in order.
    let raw = one(PATH, b"coin");
    assert_eq!(raw.len(), 172);
    let coin = ContentInformationBox::parse(&raw).expect("coin");
    assert_eq!(coin.version(), 1);
    assert_eq!(coin.mime_subtype_name().value(), b"video/vnd.dece.mp4");
    assert_eq!(coin.profile_level_idc().value(), b"avc1.4D401E");
    assert_eq!(coin.codecs().value(), b"avc1.640014");
    assert!(coin.protection().value().is_empty());
    assert_eq!(coin.languages().value(), b"und");
    let brands: Vec<(Brand, u32)> = coin
        .brands()
        .iter()
        .map(|b| (b.brand(), b.version))
        .collect();
    assert_eq!(
        brands,
        vec![(Brand::Isom, 512), (Brand::Ccff, 22), (Brand::Uvvu, 22)]
    );
    assert_eq!(coin.ids()[0].namespace().value(), b"urn:dece");
    assert_eq!(
        coin.dependent_ids()[0].asset_id().value(),
        b"urn:dece:apid:org:example:base-1"
    );
    assert!(coin.trailing().is_empty());
    assert_eq!(bytes_of(&coin), raw);
}

#[test]
fn every_track_fragment_carries_avcn_and_trik() {
    // MP4Box -diso, both fragments:
    //   <UnknownBox Size="52" Type="avcn" ... data="0x0164000AFFE10017...">
    //   <TrickPlayBox Size="17" Type="trik" Version="0" Flags="0" ...>
    //   <TrickPlayBoxEntry pic_type="1" dependency_level="1"/>
    //   <TrickPlayBoxEntry pic_type="0" dependency_level="2"/> (four times)
    let data = test_fixtures::read(PATH);
    let mut avcn = Vec::new();
    find(&data, b"avcn", &mut avcn);
    let mut trik = Vec::new();
    find(&data, b"trik", &mut trik);
    assert_eq!((avcn.len(), trik.len()), (2, 2));
    let avcc = one(PATH, b"avcC");
    for raw in &avcn {
        assert_eq!(raw.len(), 52);
        let nal = AvcNalBox::parse(raw).expect("avcn");
        assert_eq!(nal.config().profile_indication, 0x64);
        assert_eq!(nal.config().level_indication, 0x0A);
        assert_eq!(nal.config().sps.len(), 1);
        assert_eq!(&raw[8..], &avcc[8..]);
        assert_eq!(bytes_of(&nal), *raw);
    }
    for raw in &trik {
        let play = TrickPlayBox::parse(raw).expect("trik");
        let entries: Vec<(PicType, u8)> = play
            .entries()
            .iter()
            .map(|e| (e.pic_type, e.dependency_level))
            .collect();
        assert_eq!(entries[0], (PicType::Idr, 1));
        assert_eq!(entries[1..], [(PicType::Unknown, 2); 4]);
        assert_eq!(bytes_of(&play), *raw);
    }
}
