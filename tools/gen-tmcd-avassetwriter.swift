import AVFoundation
import CoreMedia
import CoreVideo

let out = URL(fileURLWithPath: CommandLine.arguments[1])
let fps = Int32(CommandLine.arguments[2])!
let startFrame = UInt32(CommandLine.arguments[3])!
let dropFlag = CommandLine.arguments.count > 4
try? FileManager.default.removeItem(at: out)
let w = try! AVAssetWriter(outputURL: out, fileType: .mov)
let vin = AVAssetWriterInput(mediaType: .video, outputSettings: [AVVideoCodecKey: AVVideoCodecType.h264, AVVideoWidthKey: 64, AVVideoHeightKey: 48])
let adaptor = AVAssetWriterInputPixelBufferAdaptor(assetWriterInput: vin, sourcePixelBufferAttributes: [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA, kCVPixelBufferWidthKey as String: 64, kCVPixelBufferHeightKey as String: 48])
var fd: CMFormatDescription?
CMTimeCodeFormatDescriptionCreate(allocator: nil, timeCodeFormatType: kCMTimeCodeFormatType_TimeCode32, frameDuration: CMTime(value: 1, timescale: fps), frameQuanta: UInt32(fps), flags: dropFlag ? kCMTimeCodeFlag_DropFrame : 0, extensions: nil, formatDescriptionOut: &fd)
let tin = AVAssetWriterInput(mediaType: .timecode, outputSettings: nil, sourceFormatHint: fd)
vin.mediaTimeScale = 600
w.add(vin); w.add(tin)
vin.addTrackAssociation(withTrackOf: tin, type: AVAssetTrack.AssociationType.timecode.rawValue)
w.startWriting(); w.startSession(atSourceTime: .zero)
for i in 0..<2 {
  var pb: CVPixelBuffer?
  CVPixelBufferCreate(nil, 64, 48, kCVPixelFormatType_32BGRA, nil, &pb)
  while !vin.isReadyForMoreMediaData { usleep(1000) }
  adaptor.append(pb!, withPresentationTime: CMTime(value: Int64(i), timescale: fps))
}
var frame = startFrame.bigEndian
var bb: CMBlockBuffer?
CMBlockBufferCreateWithMemoryBlock(allocator: nil, memoryBlock: nil, blockLength: 4, blockAllocator: nil, customBlockSource: nil, offsetToData: 0, dataLength: 4, flags: 0, blockBufferOut: &bb)
CMBlockBufferReplaceDataBytes(with: &frame, blockBuffer: bb!, offsetIntoDestination: 0, dataLength: 4)
var sb: CMSampleBuffer?
var timing = CMSampleTimingInfo(duration: CMTime(value: 2, timescale: fps), presentationTimeStamp: .zero, decodeTimeStamp: .invalid)
var size = 4
CMSampleBufferCreate(allocator: nil, dataBuffer: bb, dataReady: true, makeDataReadyCallback: nil, refcon: nil, formatDescription: fd, sampleCount: 1, sampleTimingEntryCount: 1, sampleTimingArray: &timing, sampleSizeEntryCount: 1, sampleSizeArray: &size, sampleBufferOut: &sb)
while !tin.isReadyForMoreMediaData { usleep(1000) }
tin.append(sb!)
vin.markAsFinished(); tin.markAsFinished()
let sem = DispatchSemaphore(value: 0)
w.finishWriting { sem.signal() }
sem.wait()
print(w.status.rawValue, w.error as Any)
