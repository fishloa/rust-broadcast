#!/usr/bin/env python3
"""Regenerate isobmff's MP4RA coverage table.

Reads every CSV under `private/specs-verified/mpeg/isobmff/mp4ra/` (the
private checkout), classifies each code against the crate's typed sets, and
writes `isobmff/src/coverage/mp4ra.rs`. The pinned output is what the tests
read, so this is a maintenance tool, not a build step.

The classification sets below are edited by hand when a code is typed or a held
document is added; the CSV rows themselves are never copied into the public
tree. Run `python3 tools/gen-mp4ra-coverage.py` from anywhere; it rewrites
`isobmff/src/coverage/mp4ra.rs` from the private checkout, and `cargo fmt --all`
must follow (`--check` only compares and never writes) to keep the table rustfmt-clean.
"""
import argparse
import difflib
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PRIVATE = ROOT / "private"
_PARSER = argparse.ArgumentParser()
_PARSER.add_argument("--check", action="store_true", help="compare only; exit 1 on a difference, never write")
_PARSER.add_argument("--target-root", type=Path, default=ROOT, help="tree holding the generated files")
ARGS = _PARSER.parse_args()
TARGET = ARGS.target_root
OUTPUTS = {}
import csv,glob,re

def unesc(c): return c.replace('$20',' ')
TABLES=['aux-info-types','boxes','boxes-qt','boxes-udta','brands','checksum-types','color-types','data-references','entity-groups','handlers','item-properties','item-references','item-types','key-namespaces','knownduplicates','multiview-attributes','oti','sample-entries','sample-entries-boxes','sample-entries-qt','sample-groups','schemes','stream-types','textualcontent','track-groups','track-references','track-references-qt','track-selection','uncv-profiles','unlisted']
rows={}
for t in TABLES:
    p=PRIVATE/f'specs-verified/mpeg/isobmff/mp4ra/{t}.csv'
    if t=='knownduplicates':
        rows[t]=[]; continue
    rs=list(csv.DictReader(open(p,newline='')))
    # dedupe on code, keep first spec
    seen={}
    for r in rs:
        c=unesc(r['code']).rstrip()  # canonical code (trailing spaces stripped)
        if c not in seen: seen[c]=r
    rows[t]=[(c,r) for c,r in seen.items()]

# typed global sets -----------------------------------------------------------------
def read_typed_boxes():
    s=open(ROOT/'isobmff/src/coverage.rs').read()
    return set(m.group(1).rstrip() for m in re.finditer(r'p_\w+: b"([ -~]{4})"',s))
TB=read_typed_boxes()
TYPED={
 'Box': set(TB) | {'must','eyes','hero','cams','blin','cmfy','dadj','prji','rect','ftyp','styp','mvex','emsg','senc','pssh','tenc','sthd','ccst','md5i','url','wide','tran','!mov','!mof','!six','!ssx','ttyp','tfad','tfma','spdb','3gau','rtpo','sroc','tOD','prfl','levl','ilvi','elvi','rtvi','vwdi','mvci','ldep','svdr','svip','rrgn','tiri','tibr','mvcg','mvra','buff','svpr','dstg','dsgd','srmc','srmb','ohdr','grpi','odaf','odhe','odda','odrm','icnu','infu','odtt','odrb','mdri','coin','avcn','trik','bloc','ainf','jP','jp2h','ihdr','bpcc','pclr','cmap','cdef','res','resc','resd','jp2c','uinf','ulst','svhd','proj','prhd','equi','cbmp','mshp','emib','emeb','sstl','mstv','stmg','stti','tstb','swtc','iroi','sdep','vipr','seii','3dpr','ecam','icam','JXL','jxll','jxlc','jxlp','jxli','jbrd','brob','Exif','j2kH','j2kP'},
 'QtAtom': {'albm','auth','cprt','elng','load'},
 'UdtaAtom': {'albm','alou','auth','cprt','dscp','gnre','hinf','hnti','kind','loci','ludt','perf','strk','titl','tlou','tsel','yrrc','clsf','coll','kywd','orie','rtng','thmb','urat'},
 'SampleEntry': {'avc1','avc2','avc3','avc4','avcp','hvc1','hev1','dvh1','dvhe','vvc1','vvi1','mp4v','mp4a','mp4s','m4ae','enca','encv','ac-3','ec-3','ac-4','stpp','wvtt','av01','vp09','Opus','fLaC','mha1','mha2','mhm1','mhm2','dtsc','dtsh','dtsl','dtse','tmcd','metx','mett','stxt','urim','mebx','rgan','avs3','lav3','alac','c608','c708','lpcm','in24','in32','sowt','twos','raw','fl32','fl64','ima4','ulaw','alaw','NONE','rtp','srtp','rrtp','rsrp','rtcp','stcp','prtp','rm2t','sm2t','pm2t','fdp','PNTG','QDM2','QDMC','Qclp','SVQ1','SVQ3','WRLE','agsm','ap4h','ap4x','apch','apcn','apco','apcs','aprh','aprn','civd','dvh5','dvh6','dvhp','dvi','flic','gif','h261','h263','jpeg','mjpa','mjpb','png','rle','rpza','tga','tiff','vdva','samr','sawb','sawp','sevs','s263','3glo','3gor','3gvo','resv','resa','sbtt','mjpg','dav1','mvc1','mvc2','mvc3','mvc4','svc1','svc2','svcM','mvd1','mvd2','mvd3','mvd4','a3d1','a3d2','a3d3','a3d4','hvc2','hev2','hvt1','lhv1','lht1','hvc3','hev3','hvt2','hvt3','lhe1','evc1','evm1','evs1','evs2','dva1','dvav','enc3','encf','encm','encp','encs','enct','encu','icpa','icp3','icph','icpm','icpp','icps','icpt','icpv','ixse','mlix','uncv','vvs1','vvcN','sevc','secb','secw','sqcp','ssmv','svmr','dims','tx3g','FFV1','dtsx','dtsy','evte','fpcm','iamf','ipcm','mlpa','vc-1','vp08','g719','av3a','avst','camm','j2ki'},
 'SampleEntryBox': {'hfov','avcC','vexu','hvcC','vvcC','av1C','vpcC','dac3','dec3','dac4','dOps','dfLa','ddts','mhaC','dca3','av2c','la2c','lavc','av3c','esds','m4ds','fiel','btrt','pasp','clap','colr','clli','mdcv','chnl','dmix','amve','cclv','srat','dvcC','dvvC','txtC','uriI','vttC','scrb','ccst','damr','d263','dawp','jpgC','auxi','hvtC','lhvC','vvnC','seib','vsib','3sib','qlif','svmC','devc','decb','decw','dqcp','dsmv','dvmr','dimC','diST','ftab','CoLL','SmDm','dmlp','dvc1','glbl','iacb','pcmC','silb','st3d','sv3d','udts','svcC','mvcC','svcP','mvcP','vwid','ecam','icam','d719','cuvv','v3cC'},
 'ItemProperty': {'vvcC','ispe','pasp','colr','pixi','rloc','auxC','clap','irot','lsel','imir','hvcC','avcC','av1C','a1op','a1lx','mdcv','clli','brnd','hdlp','scrb','amve','cclv','iscl','rref','crtt','mdft','udes','altt','aebr','wbbr','fobr','afbr','dobr','pano','tols','wipe','zoom','fade','splt','stpe','ssld','prdi','sstr','cmex','cmin','cexg','dadj','stag','reve','ndwt','mskC','ienc','subs','stvi','jpgC','cmpd','uncC','cpal','cpat','sbpm','cloc','fpac','oinf'},
 'ItemType': {'hvc1','avc1','av01','vvc1','evc1','hvt1','lhv1','jpeg','auvd','grid','iovl','iden','tmap','cfen','sato','Exif','mime','uri','fdel','it35','mint','mski','rgan','unci','j2k1'},
 'Reference': {'thmb','auxl','dimg','cdsc','base','tbas','exbl','iloc','font','fdel','mint','pred','prem','dpnd','mask','eroi','drgn','rpds','anot','evir'},
 'EntityGroup': {'altr','prsl','ster','eqiv','brst','tsyn','iaug','stem','aebr','wbbr','fobr','afbr','dobr','albc','favc','pano','slid','prgr','opeg','pymd','rgpa','acgl','amgl','swtk','vvcb'},
 'SampleGroup': set(re.findall(r'\(b"([ -~]{4})"\)', open('.delegate/scratch/registered_codes.txt').read())) if os.path.exists('.delegate/scratch/registered_codes.txt') else set(),
 'TrackGroup': {'msrc','ster'},
 'TrackReference': {'adda','adrc','auxl','cdsc','font','hind','hint','subt','thmb','vdep','vplx','aest','avcp','deps','oref','sabt','sbas','scal','swfr','swto','tbas','tmcd','cdep','chap','scpt','ssrc'},
 'TrackSelection': {'bitr','bwas','cdec','cgsc','fgsc','frar','lang','mela','mpsz','mtyp','nvws','resc','scsz','spsc','tesc','tile','vwsc'},
 'KeyNamespace': {'mdta','me4c','udta','uiso'},
 'Scheme': {'spkt','essg','stvi','csch','cenc','cbcs'},
 'AuxInfoType': {'cenc','cbcs'},
 'ColourType': {'nclx','rICC','prof','full','nclc'},
 'DataReference': {'url','urn','imdt','snim'},
 'Brand': {'avc1','comp','iso2','iso3','iso4','iso5','iso6','iso7','iso9','isoa','isob','isoc','isod','isom','mp71','relo','saie','dash','dsms','emsg','lmsg','msdh','msix','risx','sims','sisx','ssss','avci','avcs','evbi','evbs','evmi','evms','hevc','hevm','hevs','hevx','jpeg','jpgs','vvic','vvis','MA1A','MA1B','qt','av01','3ge6','3ge7','3ge9','3gf9','3gg6','3gg9','3gh9','3gm9','3gp4','3gp5','3gp6','3gp7','3gp8','3gp9','3gr6','3gr9','3gs6','3gs9','3gt8','3gt9','jxl','j2ki','j2is'},
 'ImageBrand': {'mif1','mif2','pred','1pic','tmap','msf1','iso8','unif','heic','heix','heim','heis','avif','avio','avis'},
 'MiafBrand': {'miaf','MiPr','MiAn','MiBu','MiAC','MiCm','MiHA','MiHB','MiHE','MiAB'},
 'Handler': {'3gsd','auxv','fdsm','hint','meta','mp7b','mp7t','null','soun','subt','vide','volv','hapt','mpd','mpdl','text','pict'},
}
# parse sample group codes from generated enum block
reg=open(ROOT/'isobmff/src/registered.rs').read()
sg=reg.split('SampleGroupType {')[1].split('}\n')[0]
TYPED['SampleGroup']=set(m.group(1).rstrip() for m in re.finditer(r'=> b"([ -~]{4})"',sg))
# likewise recompute all enum sets from registered.rs to avoid drift
for ty,key in [('Brand','Brand'),('HandlerType','Handler'),('TrackReferenceType','TrackReference'),('TrackGroupType','TrackGroup'),('TrackSelectionType','TrackSelection'),('KeyNamespace','KeyNamespace'),('RestrictedSchemeType','Scheme')]:
    blk=reg.split(ty+' {')[1].split('}\n')[0]
    TYPED[key]=set(m.group(1).rstrip() for m in re.finditer(r'=> b"([ -~]{4})"',blk))
TYPED['Brand']=TYPED['Brand']|TYPED.pop('ImageBrand')|TYPED.pop('MiafBrand')  # combined for KNOWN_BRANDS

# spec map -------------------------------------------------------------------------
HELD={'ISO','QT-TN2162','NALu Video','HEIF','3GPP','QT','DASH','AVIF','AV1-ISOBMFF','Dolby Vision','ETSI AC-3','ETSI AC-4','DTS','Event Message','MP4v2','CMAF','DVB','OMA DRM 2.0','DECE','JPEG2000','MIAF','ISO-Text','MPEG-H','UNCV','V3C-SYS','Apple','JPM','JPX','JPXR','JPSearch','JPEG Systems','ISO-UNCA','3GPP2'}
# Codes whose defining document is held but whose CSV spec name is shared with
# codes from documents that are not held. Each entry pins the CSV spec string,
# so a registry change cannot silently mark a different document as held.
HELD_BY_CODE={
 ('boxes','ID32'):'id3v2', ('handlers','ID32'):'id3v2',
 ('boxes','ccid'):'OMA DRM 2.1', ('boxes','cvru'):'OMA DRM 2.1', ('boxes','lrcu'):'OMA DRM 2.1',
 ('boxes','suep'):'ONVIF', ('boxes','cstb'):'ONVIF', ('boxes','evti'):'ATSC 3.0 A337',
 ('boxes','wmpi'):'DASH-IF watermarking',
 ('sample-entries','g719'):'ITU G.719', ('sample-entries','av3a'):'T-AI-109.7',
 ('sample-entries','avst'):'Avs2', ('sample-entries-boxes','cuvv'):'UWA', ('sample-entries-boxes','v3cC'):'V3C-SYS',
 ('brands','3gvr'):'3GPP-VR', ('brands','3vra'):'3GPP-VR', ('brands','3vrb'):'3GPP-VR',
 ('brands','3vrm'):'3GPP-VR', ('brands','3gmA'):'3GPP-DASH', ('brands','3gtv'):'3GPP-TVP',
 ('brands','opf2'):'OMA DRM 2.1', ('brands','slh1'):'SL-HDR', ('brands','slh2'):'SL-HDR',
 ('brands','slh3'):'SL-HDR', ('brands','dts1'):'DTS-HD', ('brands','dts2'):'DTS-UHD',
 ('brands','dts3'):'DTS-UHD', ('brands','cafr'):'ATSC 3.0 A345', ('brands','aid3'):'CMAF-ID3',
 ('brands','cdm1'):'SCTE-215-1-1b', ('brands','cdm4'):'SCTE-215-1-1b',
 ('brands','ca3a'):'T-AI-109.7', ('brands','iamf'):'AOM-IAMF',
 ('track-references','cdtg'):'OMAF', ('track-references','shsc'):'OMAF',
}
# Codes typed from a held final specification but never seen in a real file.
# The pair pins which MP4RA table a code belongs to, so a code reused in
# another table cannot silently acquire or lose the mark.
SPEC_ONLY={
 ('boxes','ID32'), ('handlers','ID32'),
 ('boxes','ccid'), ('boxes','cvru'), ('boxes','lrcu'),
 ('boxes','suep'), ('boxes','cstb'), ('boxes','evti'), ('boxes','wmpi'),
 ('sample-entries','g719'),
 ('sample-entries','av3a'), ('sample-entries','avst'),
 ('sample-entries-boxes','cuvv'), ('sample-entries-boxes','v3cC'),
}
NALU_POST_2017={'acgl','amgl','vvcb','evir','evc1','evcC','evs1','evs2','evsC','evm1','nnr1','nnrC','dcfi','lbli','minp','oinf','opth','pss1','rror','spid','spli','spor','sulm','trif','tsas','vopi','pprr','nfas','nfcs','nnet','mixn','recr','subp','vref','vreg','vvcN','supm','evcr','snut','cstg','alte','swtk'}
def held(table,code,spec):
    if spec=='NALu Video' and code in NALU_POST_2017: return False
    # ISO/IEC 14496-30 is held only as an editors' working draft (no date, no
    # edition), so its codes stay pinned as not held until an edition is held.
    if spec=='ISO-Text': return False
    if HELD_BY_CODE.get((table,code))==spec: return True
    return spec in HELD

# table typed kinds ------------------------------------------------------------------
TYPED_KINDS={
 'aux-info-types':['AuxInfoType'],
 'boxes':['Box'],
 'boxes-qt':['QtAtom','Box','UdtaAtom'],
 'boxes-udta':['UdtaAtom'],
 'brands':['Brand'],
 'checksum-types':[],
 'color-types':['ColourType'],
 'data-references':['DataReference'],
 'entity-groups':['EntityGroup'],
 'handlers':['Handler'],
 'item-properties':['ItemProperty'],
 'item-references':['Reference'],
 'item-types':['ItemType'],
 'key-namespaces':['KeyNamespace'],
 'knownduplicates':[],
 'multiview-attributes':['TrackSelection','Box'],
 'oti':[],
 'sample-entries':['SampleEntry'],
 'sample-entries-boxes':['SampleEntryBox','ItemProperty','Box'],
 'sample-entries-qt':['SampleEntry'],
 'sample-groups':['SampleGroup'],
 'schemes':['Scheme'],
 'stream-types':[],
 'textualcontent':[],
 'track-groups':['TrackGroup'],
 'track-references':['TrackReference'],
 'track-references-qt':['TrackReference'],
 'track-selection':['TrackSelection'],
 'uncv-profiles':[],
 'unlisted':['Box','SampleEntry','SampleEntryBox','QtAtom','KeyNamespace'],
}
NA_ALL={'oti':'not an ISOBMFF four-character code: the table lists MPEG-4 objectTypeIndication values, which no ISOBMFF box carries',
 'stream-types':'not an ISOBMFF four-character code: the table lists MPEG-2 stream_type values, which no ISOBMFF box carries',
 'textualcontent':'not a four-character code: the table is a prose list of MIME/sentence checks',
 'uncv-profiles':'not a four-character code: the table lists profile values carried inside an uncompressed-video configuration record, not a box or entry type',
 'knownduplicates':'the file is a one-line note naming a duplicate code, not a code table'}
NA_REASON={'checksum-types':'a digest algorithm identifier carried inside an integrity box, not a four-character box or entry type'}
NA_EXTRA={
 'boxes':{
  '!mof':'compressed-file container whose syntax the crate does not model (it is a box, pinned untyped-held instead)',
  'free':'free-space padding with no fields; preserved opaquely by the box walker',
  'skip':'skippable free-space padding with no fields; preserved opaquely by the box walker',
  'uuid':'extensible box header: the usertype selects the structure, so there is no single syntax',
  'fdel':'an item-information extension carried inside infe, not a box of its own',
  'clip':'reserved by the registry; no syntax is defined',
  'crgn':'reserved by the registry; no syntax is defined',
  'ctab':'reserved by the registry; no syntax is defined',
  'imap':'reserved by the registry; no syntax is defined',
  'kmat':'reserved by the registry; no syntax is defined',
  'matt':'reserved by the registry; no syntax is defined',
  'pnot':'reserved by the registry; no syntax is defined',
  'crhd':'a Media Header box type ISO/IEC 14496-14:2003 5.5.2 lists as reserved and "currently unused"; no syntax is defined for it',
  'iphd':'a Media Header box type ISO/IEC 14496-14:2003 5.5.2 lists as reserved and "currently unused"; no syntax is defined for it',
  'm7hd':'a Media Header box type ISO/IEC 14496-14:2003 5.5.2 lists as reserved and "currently unused"; no syntax is defined for it',
  'mjhd':'a Media Header box type ISO/IEC 14496-14:2003 5.5.2 lists as reserved and "currently unused"; no syntax is defined for it',
  'ochd':'a Media Header box type ISO/IEC 14496-14:2003 5.5.2 lists as reserved and "currently unused"; no syntax is defined for it',
  'odhd':'a Media Header box type ISO/IEC 14496-14:2003 5.5.2 lists as reserved and "currently unused"; no syntax is defined for it',
  'sdhd':'a Media Header box type ISO/IEC 14496-14:2003 5.5.2 lists as reserved and "currently unused"; no syntax is defined for it',
  'imif':'removed from ISO/IEC 14496-12:2026 (it was the IPMP information box, 2012 §8.12.3); the edition this crate implements defines no syntax for it',
  'ipmc':'removed from ISO/IEC 14496-12:2026 (it was the IPMP control box, 2012 §8.12.4); the edition this crate implements defines no syntax for it',
  'meco':'removed from ISO/IEC 14496-12:2026 (it was the additional metadata container box, 2012 §8.11.7); the edition this crate implements defines no syntax for it',
  'mere':'removed from ISO/IEC 14496-12:2026 (it was the meta box relation box, 2012 §8.11.8); the edition this crate implements defines no syntax for it',
  'load':'reserved by the registry; no syntax is defined',
  'jp2i':'Rec. ITU-T T.800 (06/2019) I.6 defines only the box type; the format of its contents is reserved for ITU-T | ISO, so there is no syntax',
 },
 'boxes-qt':{
  'clip':'reserved by the registry; no syntax is defined',
  'crgn':'reserved by the registry; no syntax is defined',
  'ctab':'reserved by the registry; no syntax is defined',
  'imap':'reserved by the registry; no syntax is defined',
  'kmat':'reserved by the registry; no syntax is defined',
  'matt':'reserved by the registry; no syntax is defined',
  'pnot':'reserved by the registry; no syntax is defined',
 },
 'unlisted':{
  '?vc?':'a registry pattern for sample-entry codes, not a literal four-CC',
  '3gLZ':'a registry pattern for brand codes, not a literal four-CC',
  'abcd':'a registry example, not a real code',
  'encX':'a registry template for encrypted entries, not a literal four-CC',
  'isoX':'a registry pattern for the iso2 to isod brands, one per edition of ISO/IEC 14496-12:2026 and its predecessors; not a literal four-CC, and each of those brands is typed',
  'qvXt':'a registry example brand, not a real code',
  'stuf':'a registry example metadata space, not a real code',
 },
}
NA_EXTRA['multiview-attributes']={
 'geom':'the attribute table (14496-15:2010 F.8.4) states its syntax as Unspecified, so no box layout is defined',
 'plvi':'the attribute table (14496-15:2010 F.8.4) states its syntax as Unspecified, so no box layout is defined',
 'spvi':'the attribute table (14496-15:2010 F.8.4) states its syntax as Unspecified, so no box layout is defined',
}
NA_EXTRA['boxes'].pop('!mof')

all_codes=set()
for t in TABLES:
    for c,_ in rows[t]: all_codes.add(c)

# Not held: the Apple udta atoms and the two sample groups below appear in no held document
# (the QuickTime book and Apple Stereo Video text do not define them); the V3C (23090-10) and
# UNCV (23001-17) codes rest only on drafts (second DIS, w22011), finals held as previews only.
FORCE_UNHELD={('boxes-qt','csgm'),('boxes-udta','diap'),('sample-entries','dts+'),('sample-entries','dts-'),('sample-entries-boxes','dvwC'),('sample-entries','hvc3'),('sample-entries','hev3'),('sample-entries','hvt2'),('sample-entries','hvt3'),('sample-entries','lhe1'),('sample-entries','lvc1'),('sample-entries','vvs1'),('boxes','mini'),('item-properties','evcC'),('item-properties','lhvC'),('sample-entries-boxes','dhec'),('sample-entries-boxes','lvcC'),('sample-entries-boxes','vvnC'),('sample-entries-boxes','lhvC'),('aux-info-types','stai'),('item-properties','taic'),('item-properties','itai'),('sample-entries-boxes','taic'),('brands','v3mp'),('brands','v3st'),('boxes','jumb'),('sample-entries-boxes','mvdC'),('sample-entries-boxes','a3dC'),('sample-entries-boxes','maeI'),('sample-entries-boxes','maeM'),('sample-entries-boxes','mhaD'),('sample-entries-boxes','mhaP'),('sample-entries-boxes','almo'),('sample-entries','tc64'),('sample-entries','apac'),('sample-entries','ahap'),('brands','ifrm'),('brands','jpm'),('brands','jpx'),('brands','jpsi'),('brands','jpxb'),('brands','v3mt'),('track-references','v3cs'),('boxes-udta','ades'),('boxes-udta','angl'),('boxes-udta','clfn'),('boxes-udta','clid'),('boxes-udta','cmid'),('boxes-udta','cmnm'),('boxes-udta','date'),('boxes-udta','manu'),('boxes-udta','modl'),('boxes-udta','reel'),('boxes-udta','scen'),('boxes-udta','shot'),('boxes-udta','slno'),('boxes-udta','swre'),('boxes','mmvi'),('boxes','v3sc'),('boxes','vpbb'),('boxes','vunt'),('entity-groups','eply'),('entity-groups','swpc'),('item-properties','v3cC'),('item-properties','v3tp'),('item-properties','vutp'),('item-properties','clev'),('item-properties','splz'),('item-properties','snuc'),('item-properties','disi'),('item-properties','ilcp'),('sample-entries-boxes','6vpC'),('sample-entries-boxes','v3tC'),('sample-entries-boxes','clev'),('sample-entries-boxes','splz'),('sample-entries-boxes','snuc'),('sample-entries-boxes','disi'),('sample-entries','6vpt'),('sample-entries','dyvm'),('sample-entries','v3a1'),('sample-entries','v3ag'),('sample-entries','v3c1'),('sample-entries','v3cb'),('sample-entries','v3cg'),('sample-entries','v3e1'),('sample-entries','v3eg'),('sample-entries','v3t1'),('sample-groups','seam'),('sample-groups','vaps'),('sample-groups','ilce'),('track-groups','potg'),('track-groups','vtcg'),('track-groups','scvg'),('track-groups','stvg')}

def classify(t):
    typed=set()
    for k in TYPED_KINDS[t]:
        typed |= TYPED[k] & {c for c,_ in rows[t]}
    na=[]
    if t in NA_ALL:
        for c,_ in rows[t]: na.append((c,NA_ALL[t]))
    elif t in NA_REASON:
        for c,_ in rows[t]: na.append((c,NA_REASON[t]))
    for c,reason in NA_EXTRA.get(t,{}).items():
        if any(code==c for code,_ in rows[t]): na.append((c,reason))
    na_set={c for c,_ in na}
    heldc=[]; unheldc=[]
    for c,r in rows[t]:
        if c in typed or c in na_set: continue
        spec=(r.get('specification') or '').strip()
        if (t,c) in FORCE_UNHELD:
            unheldc.append(c)
        else:
            (heldc if held(t,c,spec) else unheldc).append(c)
    return sorted(typed), sorted(heldc), sorted(unheldc), sorted(na)

out=[]
for t in TABLES:
    typed,heldc,unheldc,na=classify(t)
    out.append((t,len(rows[t]),typed,heldc,unheldc,na))


# emission -------------------------------------------------------------------------
KIND_TABLE={
 'Box':'TYPED_BOXES_MP4RA','SampleEntry':'TYPED_SAMPLE_ENTRIES','SampleEntryBox':'TYPED_SAMPLE_ENTRY_BOXES',
 'ItemProperty':'TYPED_ITEM_PROPERTIES','ItemType':'TYPED_ITEM_TYPES','Reference':'TYPED_REFERENCES',
 'EntityGroup':'TYPED_ENTITY_GROUPS','SampleGroup':'TYPED_SAMPLE_GROUPS','TrackGroup':'TYPED_TRACK_GROUPS',
 'TrackReference':'TYPED_TRACK_REFERENCES','TrackSelection':'TYPED_TRACK_SELECTION',
 'KeyNamespace':'TYPED_KEY_NAMESPACES','Scheme':'TYPED_SCHEMES','AuxInfoType':'TYPED_AUX_INFO_TYPES',
 'ColourType':'TYPED_COLOUR_TYPES','DataReference':'TYPED_DATA_REFERENCES','Brand':'KNOWN_BRANDS',
 'Handler':'KNOWN_HANDLERS','QtAtom':'TYPED_QT_ATOMS','UdtaAtom':'TYPED_UDTA_ATOMS',
}
KIND_ORDER=['Box','QtAtom','UdtaAtom','SampleEntry','SampleEntryBox','ItemProperty','ItemType','Reference','EntityGroup','SampleGroup','TrackGroup','TrackReference','TrackSelection','KeyNamespace','Scheme','AuxInfoType','ColourType','DataReference','Brand','Handler']

NOT_REG_REASONS={
 ('SampleEntry','MAC3'):'MACE 3:1 QuickTime sound entry; Apple writes it but no MP4RA table registers it',
 ('SampleEntry','MAC6'):'MACE 6:1 QuickTime sound entry; Apple writes it but no MP4RA table registers it',
 ('SampleEntry','NONE'):'QuickTime uncompressed sound entry; no MP4RA table registers it',
 ('SampleEntry','sowt'):'QuickTime little-endian PCM entry; common in .mov files but no MP4RA table registers it',
 ('SampleEntry','lav2'):'AVS2 library sample entry the crate types; MP4RA registers the avst entry only',
 ('SampleEntry','lav3'):'AVS3 library sample entry the crate types; MP4RA registers the avs3 entry only',
 ('SampleEntryBox','av2c'):'AVS2 configuration box the crate types; no MP4RA table registers it',
 ('SampleEntryBox','av3c'):'AVS3 configuration box the crate types; no MP4RA table registers it',
 ('SampleEntryBox','la2c'):'AVS2 library configuration box the crate types; no MP4RA table registers it',
 ('SampleEntryBox','lavc'):'AVS3 library configuration box the crate types; no MP4RA table registers it',
 ('SampleEntryBox','dOps'):'Opus decoder configuration box (RFC 7845); no MP4RA table registers it',
 ('SampleEntryBox','ddts'):'DTS decoder configuration box; MP4RA registers the DTS sample entries but not this box',
 ('ItemProperty','a1op'):'AVIF operating-point selector property the crate types; no MP4RA table registers it',
 ('ItemProperty','a1lx'):'AVIF layered-image-indexing property the crate types; no MP4RA table registers it',
 ('ItemProperty','cmex'):'ISO/IEC 23008-12:2025 camera extrinsic matrix property; not yet in MP4RA',
 ('ItemProperty','cmin'):'ISO/IEC 23008-12:2025 camera intrinsic matrix property; not yet in MP4RA',
 ('ItemProperty','prdi'):'ISO/IEC 23008-12:2025 progressive derived item information property; not yet in MP4RA',
 ('ItemProperty','sstr'):'ISO/IEC 23008-12:2025 single-stream property; not yet in MP4RA',
 ('Reference','anot'):'ISO/IEC 23008-12:2025 region annotation reference; not yet in MP4RA',
 ('Reference','drgn'):'ISO/IEC 23008-12:2025 derived-region reference; not yet in MP4RA',
 ('EntityGroup','prgr'):'progressive rendering entity group; MP4RA registers the slideshow and pyramid groups but not this one',
 ('SampleGroup','regm'):'ISO/IEC 23008-12:2025 region annotation sample group; not yet in MP4RA',
 ('Brand','MiHD'):'ISO/IEC 23000-22:2019 Annex A HEVC advanced HDR profile brand; not yet in MP4RA',
 ('Brand','MiHR'):'ISO/IEC 23000-22:2019 Annex A HEVC extended HDR profile brand; not yet in MP4RA',
 ('Brand','MiHH'):'ISO/IEC 23000-22:2019 Annex A HEVC advanced high profile brand; not yet in MP4RA',
 ('Brand','MiHX'):'ISO/IEC 23000-22:2019 Annex A HEVC extended high profile brand; not yet in MP4RA',
 ('SampleEntry','secb'):'3GPP2 C.S0050-B 8.4.4 EVRC-B sample entry; MP4RA registers the EVRC, 13K and SMV entries but not this one',
 ('SampleEntry','secw'):'3GPP2 C.S0050-B 8.4.5 EVRC-WB sample entry; MP4RA registers the EVRC, 13K and SMV entries but not this one',
 ('SampleEntry','svmr'):'3GPP2 C.S0050-B 8.4.8 VMR-WB sample entry; MP4RA registers the EVRC, 13K and SMV entries but not this one',
 ('SampleEntry','dims'):'3GPP TS 26.142 7.2.5 DIMS scene sample entry; no MP4RA table registers it',
 ('SampleEntryBox','devc'):'3GPP2 C.S0050-B 8.4.3.2 EVRC decoder-specific box; MP4RA registers the entry but not this box',
 ('SampleEntryBox','decb'):'3GPP2 C.S0050-B 8.4.4.2 EVRC-B decoder-specific box; no MP4RA table registers it',
 ('SampleEntryBox','decw'):'3GPP2 C.S0050-B 8.4.5.2 EVRC-WB decoder-specific box; no MP4RA table registers it',
 ('SampleEntryBox','dqcp'):'3GPP2 C.S0050-B 8.4.6.2 13K decoder-specific box; MP4RA registers the entry but not this box',
 ('SampleEntryBox','dsmv'):'3GPP2 C.S0050-B 8.4.7.2 SMV decoder-specific box; MP4RA registers the entry but not this box',
 ('SampleEntryBox','dvmr'):'3GPP2 C.S0050-B 8.4.8.2 VMR-WB decoder-specific box; no MP4RA table registers it',
 ('SampleEntryBox','dimC'):'3GPP TS 26.142 7.2.5 DIMS scene configuration box; no MP4RA table registers it',
 ('SampleEntryBox','diST'):'3GPP TS 26.142 7.2.5 DIMS script types box; no MP4RA table registers it',
 ('SampleEntryBox','ftab'):'3GPP TS 26.245 5.16 font table box of the tx3g entry; MP4RA registers the entry but not this box',
 ('SampleEntryBox','st3d'):'Spherical Video V2 RFC stereoscopic 3D box (a visual sample entry child); no MP4RA table registers it',
 ('SampleEntryBox','sv3d'):'Spherical Video V2 RFC spherical video box (a visual sample entry child); no MP4RA table registers it',
 ('SampleEntryBox','udts'):'ETSI TS 103 491 Annex B DTS-UHD specific box; MP4RA registers the dtsx/dtsy entries but not this box',
 ('SampleEntryBox','dvc1'):'SMPTE RP 2025 VC-1 specific box; MP4RA registers the vc-1 entry but not this box',
 ('SampleEntryBox','iacb'):'AOMedia IAMF configuration box; MP4RA registers the iamf entry but not this box',
 ('SampleEntryBox','glbl'):'de facto FFV1 configuration box (RFC 9043 4.3.3.2 names it, no published layout); MP4RA registers the FFV1 entry but not this box',
 ('Box','must'):'Apple Stereo Video ISOBMFF Extensions 1.0 required box types box, inside vexu and its children; no MP4RA table registers it',
 ('Box','eyes'):'Apple Stereo Video ISOBMFF Extensions 1.0 stereo view box, inside vexu; no MP4RA table registers it',
 ('Box','hero'):'Apple Stereo Video ISOBMFF Extensions 1.0 hero stereo eye description box, inside eyes; no MP4RA table registers it',
 ('Box','cams'):'Apple Stereo Video ISOBMFF Extensions 1.0 stereo camera system box, inside eyes; no MP4RA table registers it',
 ('Box','blin'):'Apple Stereo Video ISOBMFF Extensions 1.0 stereo camera system baseline box, inside cams; no MP4RA table registers it',
 ('Box','cmfy'):'Apple Stereo Video ISOBMFF Extensions 1.0 stereo comfort box, inside eyes; no MP4RA table registers it',
 ('Box','dadj'):'Apple Stereo Video ISOBMFF Extensions 1.0 stereo comfort disparity adjustment box, inside cmfy (the HEIF dadj is an item property); no MP4RA box table registers it',
 ('Box','prji'):'Apple Stereo Video ISOBMFF Extensions 1.0 projection information box, inside the vexu proj; no MP4RA table registers it',
 ('Box','rect'):'Apple Stereo Video ISOBMFF Extensions 1.0 rectilinear projection box, inside the vexu proj; no MP4RA table registers it',
 ('SampleEntryBox','hfov'):'Apple Stereo Video ISOBMFF Extensions 1.0 horizontal field of view box (a visual sample entry child); no MP4RA table registers it',
 ('Box','svhd'):'Spherical Video V2 RFC spherical video header, inside sv3d; no MP4RA table registers it',
 ('Box','proj'):'Spherical Video V2 RFC projection box, inside sv3d (Apple Stereo Video 1.0 reuses the code inside vexu); no MP4RA table registers it',
 ('Box','prhd'):'Spherical Video V2 RFC projection header, inside proj; no MP4RA table registers it',
 ('Box','equi'):'Spherical Video V2 RFC equirectangular projection, inside proj; no MP4RA table registers it',
 ('Box','cbmp'):'Spherical Video V2 RFC cubemap projection, inside proj; no MP4RA table registers it',
 ('Box','mshp'):'Spherical Video V2 RFC mesh projection, inside proj; no MP4RA table registers it',
 ('Box','emib'):'ISO/IEC 23001-18 event message instance box, carried in event track samples; no MP4RA table registers it',
 ('Box','emeb'):'ISO/IEC 23001-18 event message empty box, carried in event track samples; no MP4RA table registers it',
 ('Box','iods'):'ISO/IEC 14496-14:2003 5.1 object descriptor box; no ISO/IEC 14496-12:2026 registry table lists it',
}

def arr(codes):
    if not codes: return '&[]'
    return '&[\n' + ''.join(f'    TypedRow {{ code: "{c}" }},\n' for c in codes) + ']'

def codes_of(t):
    return [c for c,_ in rows[t]]

def rust_str(s): return s.replace('\\','\\\\').replace('"','\\"')

def emit():
    L=[]
    L.append('''//! MP4RA registration coverage: every code in every table the MP4 Registration
//! Authority publishes, partitioned into typed, pinned untyped (with and
//! without a held specification) and not-applicable.
//!
//! The tables are generated from `private/specs-verified/mpeg/isobmff/mp4ra/`
//! and pinned here so `tests/it/mp4ra.rs` can check the partition against the
//! CSVs. A typed row proves itself: a structured code parses a minimal instance
//! through the crate's parser, an enumerated identifier maps through its typed
//! enum and back. A code in no list, or in two, fails the test.
//!
//! A specification counts as held only when it is under `private/specs/` or
//! transcribed under `private/specs-verified/`. A code whose defining document
//! is not held is pinned as such rather than implemented from memory.
//!
//! Regenerate with `tools/gen-mp4ra-coverage.py` after editing the typed sets
//! or adding a held document.

/// One code a typed row names.
#[derive(Debug, Clone, Copy)]
pub struct TypedRow {
    /// The four-CC.
    pub code: &'static str,
}

/// A code that is not a structure this crate parses, with the reason.
#[derive(Debug, Clone, Copy)]
pub struct NotApplicable {
    /// The four-CC or table value.
    pub code: &'static str,
    /// Why the code is not an ISOBMFF structure.
    pub reason: &'static str,
}

/// The kind of identifier a typed table names, which selects its proof.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypedKind {
    /// A registered box.
    Box,
    /// A QuickTime atom outside the ISO box set.
    QtAtom,
    /// A QuickTime/3GPP user-data atom.
    UdtaAtom,
    /// A sample entry.
    SampleEntry,
    /// A configuration or extension box inside a sample entry.
    SampleEntryBox,
    /// An item property.
    ItemProperty,
    /// An item type.
    ItemType,
    /// An item reference type.
    Reference,
    /// An entity-grouping type.
    EntityGroup,
    /// A sample-grouping type.
    SampleGroup,
    /// A track-grouping type.
    TrackGroup,
    /// A track-reference type.
    TrackReference,
    /// A track-selection attribute.
    TrackSelection,
    /// A metadata key namespace.
    KeyNamespace,
    /// A restricted or protection scheme type.
    Scheme,
    /// A sample-auxiliary-information type.
    AuxInfoType,
    /// A colour type.
    ColourType,
    /// A data-reference entry type.
    DataReference,
    /// A file brand.
    Brand,
    /// A handler type.
    Handler,
}

impl TypedKind {
    /// The typed table this kind reads.
    #[must_use]
    pub fn rows(self) -> &'static [TypedRow] {
        match self {''')
    for k in KIND_ORDER:
        L.append(f'            Self::{k} => {KIND_TABLE[k]},')
    L.append('''        }
    }
}
''')
    for k in KIND_ORDER:
        codes=sorted(TYPED[k])
        L.append(f'\n/// The {k} codes a held document defines and this crate types.\npub const {KIND_TABLE[k]}: &[TypedRow] = {arr(codes)};\n')
    # typed not registered
    L.append('\n/// A typed code no MP4RA table lists, with the explanation the README states.\n#[derive(Debug, Clone, Copy)]\npub struct TypedNotRegistered {\n    /// The kind of identifier.\n    pub kind: TypedKind,\n    /// The four-CC.\n    pub code: &\'static str,\n    /// Why the crate types it anyway.\n    pub reason: &\'static str,\n}\n\n/// Typed codes no MP4RA table registers, each explained.\npub const TYPED_NOT_REGISTERED: &[TypedNotRegistered] = &[\n')
    for k in KIND_ORDER:
        for c in sorted(TYPED[k]-all_codes):
            reason=NOT_REG_REASONS.get((k,c),'typed by the crate but absent from every MP4RA table')
            L.append(f'    TypedNotRegistered {{ kind: TypedKind::{k}, code: "{c}", reason: "{rust_str(reason)}" }},\n')
    L.append('];\n\n')
    # spec-only codes
    for table_name, code in sorted(SPEC_ONLY):
        assert any(code == c for c,_ in rows[table_name]), f'SPEC_ONLY {table_name} {code} is not in the CSV'
    spec_only_codes=sorted({code for _,code in SPEC_ONLY})
    L.append('/// Codes typed from the specification alone; no real file containing the code was available to verify against.\n')
    L.append('pub const SPEC_ONLY: &[&str] = &[\n')
    for code in spec_only_codes:
        L.append(f'    "{code}",\n')
    L.append('];\n\n')
    # tables
    L.append('/// One MP4RA table and its partition.\n#[derive(Debug)]\npub struct Table {\n    /// The CSV file stem under `private/specs-verified/mpeg/isobmff/mp4ra/`.\n    pub csv: &\'static str,\n    /// The number of distinct codes in the CSV (duplicate rows are one code).\n    pub rows: usize,\n    /// The typed tables whose codes this table reads.\n    pub typed: &\'static [TypedKind],\n    /// Codes the crate does not type, whose defining document is held.\n    pub untyped_held: &\'static [&\'static str],\n    /// Codes the crate does not type, whose defining document is not held.\n    pub untyped_unheld: &\'static [&\'static str],\n    /// Codes that are not ISOBMFF structures this crate parses.\n    pub not_applicable: &\'static [NotApplicable],\n}\n\n/// Every MP4RA table, in the order the private README lists them.\npub const TABLES: &[Table] = &[\n')
    for t,n,typed,h,u,na in out:
        kinds=TYPED_KINDS[t]
        kindlist='&[' + ', '.join(f'TypedKind::{k}' for k in kinds) + ']'
        L.append(f'    Table {{\n        csv: "{t}",\n        rows: {n},\n        typed: {kindlist},\n        untyped_held: &[{", ".join(chr(34)+c+chr(34) for c in h)}],\n        untyped_unheld: &[{", ".join(chr(34)+c+chr(34) for c in u)}],\n        not_applicable: &[{", ".join(f"NotApplicable {{ code: {chr(34)}{c}{chr(34)}, reason: {chr(34)}{rust_str(r)}{chr(34)} }}" for c,r in na)}],\n    }},\n')
    L.append('];\n')
    OUTPUTS[Path('isobmff/src/coverage/mp4ra.rs')] = rustfmt(''.join(L))


def emit_readme():
    """Rewrite the README count table and its total from the same partition."""
    rel = Path('isobmff/README.md')
    text = (TARGET/rel).read_text()
    lines = text.splitlines()
    totals = [0, 0, 0, 0, 0]
    for i, line in enumerate(lines):
        if not line.startswith('| `'):
            continue
        name, sep, rest = line[3:].partition('.csv` | ')
        if not sep or name not in TABLES_SET:
            continue
        typed = set()
        for k in TYPED_KINDS[name]:
            typed |= TYPED[k]
        codes = codes_of(name)
        typed_n = len(typed & set(codes))
        rows_n = len(codes)
        held = next(x for x in out if x[0] == name)[3]
        unheld = next(x for x in out if x[0] == name)[4]
        na = next(x for x in out if x[0] == name)[5]
        cells = [rows_n, typed_n, len(held), len(unheld), len(na)]
        for j in range(5):
            totals[j] += cells[j]
        lines[i] = f'| `{name}.csv` | ' + ' | '.join(str(c) for c in cells) + ' |'
    for i, line in enumerate(lines):
        if line.startswith('| **Total** |'):
            lines[i] = '| **Total** | ' + ' | '.join(str(c) for c in totals) + ' |'
    lines = emit_unheld_table(lines)
    OUTPUTS[rel] = chr(10).join(lines) + chr(10)


def held_untyped_by_spec():
    """Held-untyped codes per specification, from the CSV the table came from."""
    spec_of = {}
    for t in TABLES:
        for code, row in rows[t]:
            spec_of.setdefault(code, (row.get('specification') or '').strip())
    counts = {}
    for _, _, _, held, _, _ in out:
        for code in held:
            spec = spec_of.get(code, '')
            counts[spec] = counts.get(spec, 0) + 1
    return sorted(counts.items(), key=lambda kv: (-kv[1], kv[0]))


def emit_unheld_table(lines):
    """Rewrite the per-specification table of codes the crate does not type."""
    try:
        start = next(i for i, l in enumerate(lines) if l.startswith('| Specification | Codes |'))
    except StopIteration:
        return lines
    end = start + 2
    while end < len(lines) and lines[end].startswith('|'):
        end += 1
    body = [f'| {spec or "unassigned"} | {count} |' for spec, count in held_untyped_by_spec()]
    return lines[:start + 2] + body + lines[end:]


def rustfmt(source):
    done = subprocess.run(['rustfmt', '--edition', '2024'], input=source, text=True,
                          capture_output=True, cwd=ROOT, check=True)
    return done.stdout


def main():
    TABLES_SET.update(TABLES)
    emit()
    emit_readme()
    stale = False
    for rel, new in OUTPUTS.items():
        path = TARGET/rel
        old = path.read_text() if path.exists() else ''
        if ARGS.check:
            if old != new:
                stale = True
                sys.stdout.writelines(difflib.unified_diff(
                    old.splitlines(keepends=True), new.splitlines(keepends=True),
                    fromfile=str(rel), tofile=str(rel) + ' (generated)'))
        else:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(new)
    if stale:
        print('stale: rerun tools/gen-mp4ra-coverage.py and cargo fmt --all', file=sys.stderr)
        sys.exit(1)


TABLES_SET = set()
main()


