# What is held but not typed

[isobmff on docs.rs](https://docs.rs/isobmff) · [README][crate-readme] · [Index][index] · [Movie, tracks and media information][movie_and_tracks] · [Sample tables and sample groups][sample_tables] · [Movie fragments and event messages][fragments] · [Protection and encryption][encryption] · [Metadata and user data][metadata] · [Metadata tracks and timed events][metadata_tracks] · [Still images and items][still_images] · [QuickTime][quicktime] · [Hint tracks, file delivery and streaming formats][hint_and_delivery] · [Other boxes][other_boxes] · [Sample entries][sample_entries] · [Codec configuration records and sample-entry children][codec_config] · [Sample groups][sample_groups] · [Identifiers typed as enums][identifiers] · [What is held but not typed][not_typed]

Every MP4RA code the crate does not type, from the pinned partition in `isobmff::coverage::mp4ra`. Generated: see the [index][index].

<!-- BEGIN GENERATED: mp4-boxes-not-typed (tools/gen-mp4-boxes-doc.py) -->
## Listed as typed, but nothing parses them

The coverage tables count these codes, but no type in the crate reads or writes a box of this code: an entry or box of this type stays an opaque `Unknown` value with its bytes kept. They are not counted as typed anywhere in these pages.

| Code | Role | Where the code appears |
|---|---|---|
| `encv` | sample entry | protected visual entry: read as [`SampleEntryVariant::Unknown`](https://docs.rs/isobmff/latest/isobmff/init_segment/enum.SampleEntryVariant.html) (an `OpaqueBox`); its `sinf` child is typed through [`sinf_of_sample_entry`](https://docs.rs/isobmff/latest/isobmff/cenc/fn.sinf_of_sample_entry.html) and the cleartext entry it wraps through [`clear_sample_entry`](https://docs.rs/isobmff/latest/isobmff/cenc/fn.clear_sample_entry.html) |

## MP4 Registration Authority codes the crate does not type

| MP4RA table | Codes | Typed | Held, not typed | Not held | Not an ISOBMFF structure |
|---|---|---|---|---|---|
| `aux-info-types` | 7 | 2 | 0 | 5 | 0 |
| `boxes` | 281 | 205 | 0 | 52 | 24 |
| `boxes-qt` | 16 | 7 | 0 | 2 | 7 |
| `boxes-udta` | 42 | 24 | 0 | 18 | 0 |
| `brands` | 291 | 181 | 0 | 110 | 0 |
| `checksum-types` | 2 | 0 | 0 | 0 | 2 |
| `color-types` | 5 | 5 | 0 | 0 | 0 |
| `data-references` | 4 | 4 | 0 | 0 | 0 |
| `entity-groups` | 29 | 24 | 0 | 5 | 0 |
| `handlers` | 49 | 40 | 0 | 9 | 0 |
| `item-properties` | 85 | 57 | 0 | 28 | 0 |
| `item-references` | 19 | 18 | 0 | 1 | 0 |
| `item-types` | 27 | 23 | 0 | 4 | 0 |
| `key-namespaces` | 4 | 4 | 0 | 0 | 0 |
| `knownduplicates` | 0 | 0 | 0 | 0 | 0 |
| `multiview-attributes` | 14 | 11 | 0 | 0 | 3 |
| `oti` | 55 | 0 | 0 | 0 | 55 |
| `sample-entries` | 191 | 140 | 0 | 51 | 0 |
| `sample-entries-boxes` | 100 | 64 | 0 | 36 | 0 |
| `sample-entries-qt` | 59 | 45 | 0 | 14 | 0 |
| `sample-groups` | 67 | 58 | 0 | 9 | 0 |
| `schemes` | 24 | 8 | 0 | 16 | 0 |
| `stream-types` | 15 | 0 | 0 | 0 | 15 |
| `textualcontent` | 25 | 0 | 0 | 0 | 25 |
| `track-groups` | 10 | 5 | 0 | 5 | 0 |
| `track-references` | 44 | 41 | 0 | 3 | 0 |
| `track-references-qt` | 5 | 5 | 0 | 0 | 0 |
| `track-selection` | 18 | 17 | 0 | 1 | 0 |
| `uncv-profiles` | 17 | 0 | 0 | 0 | 17 |
| `unlisted` | 61 | 46 | 0 | 8 | 7 |

*Held, not typed*: the defining document is held and the crate does not type the code yet. *Not held*: the defining document is not held, so the code is pinned as untyped rather than implemented from memory. *Not an ISOBMFF structure*: reserved, removed, or not a box.

## `aux-info-types`

Not held: `cbc1`, `cens`, `stai`, `suid`, `sve1`.

## `boxes`

Not held: `2dqr`, `2dss`, `JXS`, `UITS`, `bidx`, `bmdm`, `coif`, `covi`, `dihd`, `dint`, `dmon`, `fidx`, `fovd`, `fovi`, `frpa`, `fvsi`, `hpix`, `jptp`, `jpvi`, `jpvs`, `jumb`, `jxpl`, `loop`, `meof`, `mesh`, `mini`, `mmvi`, `movd`, `otcf`, `ovly`, `pdat`, `pfhd`, `pfil`, `ploc`, `povd`, `prfr`, `pseg`, `pshd`, `ptle`, `rosc`, `rotn`, `rvif`, `rwpk`, `sdvp`, `sprg`, `srqr`, `sumi`, `surl`, `v3sc`, `vpbb`, `vssn`, `vunt`.

Not an ISOBMFF structure:

- `clip`: reserved by the registry; no syntax is defined
- `crgn`: reserved by the registry; no syntax is defined
- `crhd`: a Media Header box type ISO/IEC 14496-14:2003 5.5.2 lists as reserved and "currently unused"; no syntax is defined for it
- `ctab`: reserved by the registry; no syntax is defined
- `fdel`: an item-information extension carried inside infe, not a box of its own
- `free`: free-space padding with no fields; preserved opaquely by the box walker
- `imap`: reserved by the registry; no syntax is defined
- `imif`: removed from ISO/IEC 14496-12:2026 (it was the IPMP information box, 2012 §8.12.3); the edition this crate implements defines no syntax for it
- `iphd`: a Media Header box type ISO/IEC 14496-14:2003 5.5.2 lists as reserved and "currently unused"; no syntax is defined for it
- `ipmc`: removed from ISO/IEC 14496-12:2026 (it was the IPMP control box, 2012 §8.12.4); the edition this crate implements defines no syntax for it
- `jp2i`: Rec. ITU-T T.800 (06/2019) I.6 defines only the box type; the format of its contents is reserved for ITU-T \| ISO, so there is no syntax
- `kmat`: reserved by the registry; no syntax is defined
- `load`: reserved by the registry; no syntax is defined
- `m7hd`: a Media Header box type ISO/IEC 14496-14:2003 5.5.2 lists as reserved and "currently unused"; no syntax is defined for it
- `matt`: reserved by the registry; no syntax is defined
- `meco`: removed from ISO/IEC 14496-12:2026 (it was the additional metadata container box, 2012 §8.11.7); the edition this crate implements defines no syntax for it
- `mere`: removed from ISO/IEC 14496-12:2026 (it was the meta box relation box, 2012 §8.11.8); the edition this crate implements defines no syntax for it
- `mjhd`: a Media Header box type ISO/IEC 14496-14:2003 5.5.2 lists as reserved and "currently unused"; no syntax is defined for it
- `ochd`: a Media Header box type ISO/IEC 14496-14:2003 5.5.2 lists as reserved and "currently unused"; no syntax is defined for it
- `odhd`: a Media Header box type ISO/IEC 14496-14:2003 5.5.2 lists as reserved and "currently unused"; no syntax is defined for it
- `pnot`: reserved by the registry; no syntax is defined
- `sdhd`: a Media Header box type ISO/IEC 14496-14:2003 5.5.2 lists as reserved and "currently unused"; no syntax is defined for it
- `skip`: skippable free-space padding with no fields; preserved opaquely by the box walker
- `uuid`: extensible box header: the usertype selects the structure, so there is no single syntax

## `boxes-qt`

Not held: `csgm`, `dcfD`.

Not an ISOBMFF structure:

- `clip`: reserved by the registry; no syntax is defined
- `crgn`: reserved by the registry; no syntax is defined
- `ctab`: reserved by the registry; no syntax is defined
- `imap`: reserved by the registry; no syntax is defined
- `kmat`: reserved by the registry; no syntax is defined
- `matt`: reserved by the registry; no syntax is defined
- `pnot`: reserved by the registry; no syntax is defined

## `boxes-udta`

Not held: `ades`, `angl`, `clfn`, `clid`, `cmid`, `cmnm`, `ctlc`, `date`, `diap`, `hpix`, `manu`, `modl`, `prmd`, `reel`, `scen`, `shot`, `slno`, `swre`.

## `brands`

Not held: `ARRI`, `CAEP`, `CDes`, `LCAG`, `M4A`, `M4B`, `M4P`, `M4V`, `MFSM`, `MGSV`, `MPPI`, `MSNV`, `ROSS`, `SAV1`, `SEAU`, `SEBK`, `XAVC`, `XFVC`, `adti`, `avde`, `bbxm`, `cabl`, `caqv`, `chev`, `cuvd`, `cvid`, `da0a`, `da0b`, `da1a`, `da1b`, `da2a`, `da2b`, `da3a`, `da3b`, `db1p`, `db2g`, `db4g`, `db4h`, `dby1`, `dmb1`, `dv1a`, `dv1b`, `dv2a`, `dv2b`, `dv3a`, `dv3b`, `dxo`, `geo1`, `gltf`, `heoi`, `hevd`, `hevi`, `ifaa`, `ifah`, `ifai`, `ifas`, `ifau`, `ifav`, `ifhd`, `ifhh`, `ifhr`, `ifhs`, `ifhu`, `ifhx`, `ifrm`, `ifsd`, `isc2`, `j2ks`, `jaii`, `jpm`, `jpoi`, `jpsi`, `jpx`, `jpxb`, `jxs`, `jxsc`, `jxsi`, `jxss`, `mj2s`, `mjp2`, `mp21`, `mpuf`, `muxa`, `niko`, `nlsl`, `oa2d`, `oabl`, `ompp`, `opx2`, `ovdp`, `ovly`, `paff`, `pana`, `pmff`, `pnvi`, `sdv`, `senv`, `siti`, `sitv`, `sm01`, `ttml`, `ttwv`, `uhvi`, `v3mp`, `v3mt`, `v3st`, `vvci`, `vvoi`, `vwpt`, `yt4`.

## `checksum-types`

Not an ISOBMFF structure:

- `md5`: a digest algorithm identifier carried inside an integrity box, not a four-character box or entry type
- `sha1`: a digest algorithm identifier carried inside an integrity box, not a four-character box or entry type

## `entity-groups`

Not held: `eply`, `oval`, `ovbg`, `swpc`, `vipo`.

## `handlers`

Not held: `GRAP`, `avmd`, `dvmd`, `gesm`, `hpix`, `mp21`, `nnet`, `nrtm`, `smhr`.

## `item-properties`

Not held: `clev`, `covi`, `disi`, `evcC`, `fovi`, `fvsi`, `iaux`, `iivo`, `ilcp`, `itai`, `jaih`, `jxsH`, `lhvC`, `mcrs`, `mtxf`, `nnrC`, `ovly`, `prfr`, `rotn`, `rwpk`, `snuc`, `splz`, `taic`, `tiep`, `v3cC`, `v3tp`, `vssn`, `vutp`.

## `item-references`

Not held: `auxr`.

## `item-types`

Not held: `auxi`, `jai0`, `jxs1`, `nnr1`.

## `multiview-attributes`

Not an ISOBMFF structure:

- `geom`: the attribute table (14496-15:2010 F.8.4) states its syntax as Unspecified, so no box layout is defined
- `plvi`: the attribute table (14496-15:2010 F.8.4) states its syntax as Unspecified, so no box layout is defined
- `spvi`: the attribute table (14496-15:2010 F.8.4) states its syntax as Unspecified, so no box layout is defined

## `oti`

Not an ISOBMFF structure:

- `00`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `01`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `02`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `03`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `04`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `05`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `06`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `07`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `08`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `09`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `0A`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `20`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `21`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `22`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `23`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `40`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `60`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `61`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `62`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `63`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `64`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `65`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `66`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `67`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `68`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `69`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `6A`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `6B`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `6C`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `6D`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `6E`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `A0`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `A1`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `A2`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `A3`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `A4`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `A5`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `A6`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `A7`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `A8`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `A9`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `AA`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `AB`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `AC`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `AD`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `AE`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `AF`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `B0`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `B1`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `B2`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `B3`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `C0 - E0`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `E1`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `E2 - FE`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries
- `FF`: not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries

## `sample-entries`

Not held: `2dcc`, `6vpt`, `STGS`, `a3ds`, `ahap`, `apac`, `apv1`, `cavs`, `cndm`, `depi`, `dfce`, `dipi`, `dra1`, `drac`, `dts+`, `dts-`, `dyol`, `dyvm`, `dyvp`, `ec+3`, `g726`, `invo`, `invp`, `jaim`, `jxsm`, `lvc1`, `m2ts`, `mjp2`, `ocpc`, `oksd`, `rcvp`, `rtmd`, `rv60`, `rvp2`, `savp`, `scl6`, `stmd`, `tc64`, `ttsl`, `unid`, `v3a1`, `v3ag`, `v3c1`, `v3cb`, `v3cg`, `v3e1`, `v3eg`, `v3t1`, `vqem`, `vqme`, `vrsp`.

## `sample-entries-boxes`

Not held: `6vpC`, `a3dC`, `acxd`, `almo`, `apvC`, `ccfg`, `clev`, `dhec`, `disi`, `dvwC`, `evcC`, `evsC`, `jaiC`, `leqi`, `lvcC`, `maeI`, `maeM`, `mhaD`, `mhaP`, `mvdC`, `pdc1`, `pdi1`, `prmr`, `savC`, `snuc`, `splz`, `taic`, `udc1`, `udc2`, `udex`, `udi1`, `udi2`, `ueqc`, `ueqi`, `v3tC`, `vlab`.

## `sample-entries-qt`

Not held: `CFHD`, `DV10`, `DVOO`, `DVOR`, `DVTV`, `DVVT`, `HD10`, `M105`, `Shr0`, `Shr1`, `Shr2`, `Shr3`, `Shr4`, `drac`.

## `sample-groups`

Not held: `2dsr`, `ilce`, `nfas`, `nfcs`, `pprr`, `seam`, `seig`, `tmsh`, `vaps`.

## `schemes`

Not held: `cbc1`, `cbcs`, `cenc`, `cens`, `cva1`, `cva2`, `cvar`, `ecov`, `erc2`, `ercm`, `erpv`, `fodv`, `meov`, `modv`, `podv`, `sve1`.

## `stream-types`

Not an ISOBMFF structure:

- `00`: not an ISOBMFF four-character code: the table lists MPEG-2 stream_type values, which no ISOBMFF box carries
- `01`: not an ISOBMFF four-character code: the table lists MPEG-2 stream_type values, which no ISOBMFF box carries
- `02`: not an ISOBMFF four-character code: the table lists MPEG-2 stream_type values, which no ISOBMFF box carries
- `03`: not an ISOBMFF four-character code: the table lists MPEG-2 stream_type values, which no ISOBMFF box carries
- `04`: not an ISOBMFF four-character code: the table lists MPEG-2 stream_type values, which no ISOBMFF box carries
- `05`: not an ISOBMFF four-character code: the table lists MPEG-2 stream_type values, which no ISOBMFF box carries
- `06`: not an ISOBMFF four-character code: the table lists MPEG-2 stream_type values, which no ISOBMFF box carries
- `07`: not an ISOBMFF four-character code: the table lists MPEG-2 stream_type values, which no ISOBMFF box carries
- `08`: not an ISOBMFF four-character code: the table lists MPEG-2 stream_type values, which no ISOBMFF box carries
- `09`: not an ISOBMFF four-character code: the table lists MPEG-2 stream_type values, which no ISOBMFF box carries
- `0A`: not an ISOBMFF four-character code: the table lists MPEG-2 stream_type values, which no ISOBMFF box carries
- `0B`: not an ISOBMFF four-character code: the table lists MPEG-2 stream_type values, which no ISOBMFF box carries
- `0C`: not an ISOBMFF four-character code: the table lists MPEG-2 stream_type values, which no ISOBMFF box carries
- `0D`: not an ISOBMFF four-character code: the table lists MPEG-2 stream_type values, which no ISOBMFF box carries
- `20- 3F`: not an ISOBMFF four-character code: the table lists MPEG-2 stream_type values, which no ISOBMFF box carries

## `textualcontent`

Not an ISOBMFF structure:

- ` or`: not a four-character code: the table is a prose list of MIME/sentence checks
- ` to`: not a four-character code: the table is a prose list of MIME/sentence checks
- `.mp4`: not a four-character code: the table is a prose list of MIME/sentence checks
- `1111`: not a four-character code: the table is a prose list of MIME/sentence checks
- `3gpp`: not a four-character code: the table is a prose list of MIME/sentence checks
- `Name`: not a four-character code: the table is a prose list of MIME/sentence checks
- `PG13`: not a four-character code: the table is a prose list of MIME/sentence checks
- `VXYZ`: not a four-character code: the table is a prose list of MIME/sentence checks
- `also`: not a four-character code: the table is a prose list of MIME/sentence checks
- `atom`: not a four-character code: the table is a prose list of MIME/sentence checks
- `file`: not a four-character code: the table is a prose list of MIME/sentence checks
- `font`: not a four-character code: the table is a prose list of MIME/sentence checks
- `heif`: not a four-character code: the table is a prose list of MIME/sentence checks
- `hint`: not a four-character code: the table is a prose list of MIME/sentence checks
- `name`: not a four-character code: the table is a prose list of MIME/sentence checks
- `size`: not a four-character code: the table is a prose list of MIME/sentence checks
- `star`: not a four-character code: the table is a prose list of MIME/sentence checks
- `subs`: not a four-character code: the table is a prose list of MIME/sentence checks
- `sync`: not a four-character code: the table is a prose list of MIME/sentence checks
- `true`: not a four-character code: the table is a prose list of MIME/sentence checks
- `ttml`: not a four-character code: the table is a prose list of MIME/sentence checks
- `type`: not a four-character code: the table is a prose list of MIME/sentence checks
- `walk`: not a four-character code: the table is a prose list of MIME/sentence checks
- `warp`: not a four-character code: the table is a prose list of MIME/sentence checks
- `wrap`: not a four-character code: the table is a prose list of MIME/sentence checks

## `track-groups`

Not held: `2dsr`, `potg`, `scvg`, `stvg`, `vtcg`.

## `track-references`

Not held: `supm`, `v3cs`, `vatt`.

## `track-selection`

Not held: `swtk`.

## `uncv-profiles`

Not an ISOBMFF structure:

- `2vuy`: not a four-character code: the table lists profile values carried inside an uncompressed-video configuration record, not a box or entry type
- `abgr`: not a four-character code: the table lists profile values carried inside an uncompressed-video configuration record, not a box or entry type
- `i420`: not a four-character code: the table lists profile values carried inside an uncompressed-video configuration record, not a box or entry type
- `nv12`: not a four-character code: the table lists profile values carried inside an uncompressed-video configuration record, not a box or entry type
- `nv21`: not a four-character code: the table lists profile values carried inside an uncompressed-video configuration record, not a box or entry type
- `rgb3`: not a four-character code: the table lists profile values carried inside an uncompressed-video configuration record, not a box or entry type
- `rgba`: not a four-character code: the table lists profile values carried inside an uncompressed-video configuration record, not a box or entry type
- `v210`: not a four-character code: the table lists profile values carried inside an uncompressed-video configuration record, not a box or entry type
- `v216`: not a four-character code: the table lists profile values carried inside an uncompressed-video configuration record, not a box or entry type
- `v308`: not a four-character code: the table lists profile values carried inside an uncompressed-video configuration record, not a box or entry type
- `v408`: not a four-character code: the table lists profile values carried inside an uncompressed-video configuration record, not a box or entry type
- `v410`: not a four-character code: the table lists profile values carried inside an uncompressed-video configuration record, not a box or entry type
- `vyuy`: not a four-character code: the table lists profile values carried inside an uncompressed-video configuration record, not a box or entry type
- `y210`: not a four-character code: the table lists profile values carried inside an uncompressed-video configuration record, not a box or entry type
- `yuv1`: not a four-character code: the table lists profile values carried inside an uncompressed-video configuration record, not a box or entry type
- `yuv2`: not a four-character code: the table lists profile values carried inside an uncompressed-video configuration record, not a box or entry type
- `yvyu`: not a four-character code: the table lists profile values carried inside an uncompressed-video configuration record, not a box or entry type

## `unlisted`

Not held: `ctim`, `payl`, `sttg`, `vlab`, `vsid`, `vtta`, `vttc`, `vtte`.

Not an ISOBMFF structure:

- `3gLZ`: a registry pattern for brand codes, not a literal four-CC
- `?vc?`: a registry pattern for sample-entry codes, not a literal four-CC
- `abcd`: a registry example, not a real code
- `encX`: a registry template for encrypted entries, not a literal four-CC
- `isoX`: a registry pattern for the iso2 to isod brands, one per edition of ISO/IEC 14496-12:2026 and its predecessors; not a literal four-CC, and each of those brands is typed
- `qvXt`: a registry example brand, not a real code
- `stuf`: a registry example metadata space, not a real code
<!-- END GENERATED: mp4-boxes-not-typed -->

[codec_config]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/codec-config.md
[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/README.md
[encryption]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/encryption.md
[fragments]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/fragments.md
[hint_and_delivery]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/hint-and-delivery.md
[identifiers]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/identifiers.md
[index]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/BOXES.md
[metadata]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata.md
[metadata_tracks]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata-tracks.md
[movie_and_tracks]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/movie-and-tracks.md
[not_typed]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/not-typed.md
[other_boxes]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/other-boxes.md
[quicktime]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/quicktime.md
[sample_entries]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-entries.md
[sample_groups]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-groups.md
[sample_tables]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-tables.md
[still_images]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/still-images.md
