set(SOURCES
    Codecs/AudioPacketDurationParser.cpp
    Codecs/FLAC.cpp
    Codecs/Opus.cpp
    Codecs/Vorbis.cpp
    ContainerID.cpp
    Containers/ADTS/ADTSDemuxer.cpp
    Containers/ADTS/FrameHeader.cpp
    Containers/ADTS/Reader.cpp
    Containers/FLAC/FLACDemuxer.cpp
    Containers/FLAC/Reader.cpp
    Containers/FrameScanTimeline.cpp
    Containers/ID3.cpp
    Containers/ISOBMFF/FragmentSampleIterator.cpp
    Containers/ISOBMFF/ISOBMFFDemuxer.cpp
    Containers/ISOBMFF/SampleIterator.cpp
    Containers/ISOBMFF/Reader.cpp
    Containers/ISOBMFF/Streamer.cpp
    Containers/Matroska/MatroskaDemuxer.cpp
    Containers/Matroska/Reader.cpp
    Containers/Matroska/SampleIterator.cpp
    Containers/Matroska/Streamer.cpp
    Containers/Matroska/TrackBlockContext.cpp
    Containers/MP3/FrameHeader.cpp
    Containers/MP3/MP3Demuxer.cpp
    Containers/MP3/Reader.cpp
    Containers/MP3/StreamInfo.cpp
    Containers/Ogg/OggDemuxer.cpp
    Containers/Ogg/Reader.cpp
    Containers/WAV/Reader.cpp
    Containers/WAV/WAVDemuxer.cpp
    DemuxerRegistry.cpp
    DemuxerScanState.cpp
    IncrementallyPopulatedStream.cpp
    MediaSourceExtensions/ISOBMFFByteStreamParser.cpp
    MediaSourceExtensions/WebMByteStreamParser.cpp
    MediaSupport.cpp
    PlaybackDebugInfo.cpp
    TimeRanges.cpp
    Track.cpp
)

ladybird_lib(LibMedia media EXPLICIT_SYMBOL_EXPORT)
test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME libmedia_rust)
target_link_libraries(LibMedia PRIVATE LibCore LibCrypto LibIPC LibGfx LibThreading LibUnicode)
target_link_libraries(LibMedia PUBLIC LibAudio LibMediaCodecs)
