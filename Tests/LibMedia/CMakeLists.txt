ladybird_test_suite(LibMedia)

set(TEST_SOURCES
    LoadBundledFFmpeg.cpp
    TestADTSDemuxer.cpp
    TestADTSFrameHeader.cpp
    TestADTSReader.cpp
    TestAV1Decode.cpp
    TestAudioBlockTimingRing.cpp
    TestAudioDiscardIntervals.cpp
    TestAudioMixer.cpp
    TestAudioSinks.cpp
    TestBitReader.cpp
    TestBufferedRanges.cpp
    TestCICP.cpp
    TestCodecConfigurations.cpp
    TestCodecParameters.cpp
    TestCodedFrame.cpp
    TestContainerID.cpp
    TestDecodedAudioProducer.cpp
    TestDecodedVideoProducer.cpp
    TestDecoderRegistry.cpp
    TestDemuxerRegistry.cpp
    TestDisplayingVideoSink.cpp
    TestFFmpegAudioConverter.cpp
    TestFFmpegAudioNormalization.cpp
    TestFLACDemuxer.cpp
    TestFrameScanTimeline.cpp
    TestID3.cpp
    TestIncrementallyPopulatedStream.cpp
    TestISOBMFF.cpp
    TestLiveDemuxer.cpp
    TestMatroskaDemuxer.cpp
    TestMediaSupport.cpp
    TestMediaTime.cpp
    TestMP3Demuxer.cpp
    TestMP3FrameHeader.cpp
    TestMP3Reader.cpp
    TestMP3StreamInfo.cpp
    TestNonReferenceFrameDetector.cpp
    TestOggDemuxer.cpp
    TestPairedVideoDecoders.cpp
    TestParseMatroska.cpp
    TestPipelineNodes.cpp
    TestPlaybackManager.cpp
    TestRawYUV.cpp
    TestRemoteVideoDecoder.cpp
    TestRemoteVideoNode.cpp
    TestSourceBufferDemuxer.cpp
    TestTimeRanges.cpp
    TestVideoEncoder.cpp
    TestVideoFramePool.cpp
    TestVorbisDecode.cpp
    TestVP9Decode.cpp
    TestWebMByteStreamParser.cpp
    TestWav.cpp
    TestWAVDemuxer.cpp
)

if (APPLE)
    list(APPEND TEST_SOURCES
        TestAudioToolboxDecode.cpp
        TestVideoToolboxDecode.cpp
    )
endif()
if (WIN32)
    list(APPEND TEST_SOURCES
        TestD3D12Decode.cpp
        TestWindowsMediaFoundationAudioDecode.cpp
        TestWindowsMediaFoundationDecode.cpp
    )
endif()
if (LINUX)
    list(APPEND TEST_SOURCES
        TestH264Decode.cpp
        TestH265Decode.cpp
    )
    if (USE_VULKAN_DMABUF_IMAGES)
        list(APPEND TEST_SOURCES TestFFmpegVulkanDecode.cpp)
    endif()
    if (USE_VAAPI)
        list(APPEND TEST_SOURCES TestFFmpegVAAPIDecode.cpp)
    endif()

    # Loads the bundled libavcodec in place of a system one, which needs it to be a shared library.
    find_library(LADYBIRD_BUNDLED_LIBAVCODEC NAMES ${AVCODEC_LIBRARIES} PATHS ${AVCODEC_LIBRARY_DIRS} NO_DEFAULT_PATH REQUIRED)
    if (LADYBIRD_BUNDLED_LIBAVCODEC MATCHES "\\${CMAKE_SHARED_LIBRARY_SUFFIX}$")
        list(APPEND TEST_SOURCES TestSystemFFmpeg.cpp)
    endif()
endif()

target_sources(TestLibMedia PRIVATE ${TEST_SOURCES})

if (NOT WIN32)
    # The decoder server that the unit tests of the MediaServer crate decode through. Cargo links it into their binary,
    # so it is a library.
    add_library(LibMediaTestSupport SHARED VideoDecoderServerTestHook.cpp)
    set_target_properties(LibMediaTestSupport PROPERTIES OUTPUT_NAME lagom-mediatestsupport)
    target_link_libraries(LibMediaTestSupport PRIVATE AK LibCore LibGfx LibIPC LibMedia LibMediaCodecs LibThreading)
endif()
target_link_libraries(TestLibMedia PRIVATE LibAudio LibFileSystem LibGfx LibIPC LibMedia LibMediaCodecs LibThreading)
# The header of FFmpegChannelLayout includes FFmpeg's headers.
if (LINUX AND NOT ANDROID)
    ladybird_use_bundled_ffmpeg_headers(TestLibMedia)
else()
    target_link_libraries(TestLibMedia PRIVATE PkgConfig::AVCODEC PkgConfig::AVUTIL)
endif()

if ("TestFFmpegVulkanDecode.cpp" IN_LIST TEST_SOURCES)
    target_link_libraries(TestLibMedia PRIVATE LibPlatformFeatures Vulkan::Vulkan)
endif()

if (WIN32)
    target_link_libraries(TestLibMedia PRIVATE LibPlatformFeatures dxguid)
endif()

if ("TestH265Decode.cpp" IN_LIST TEST_SOURCES)
    target_link_libraries(TestLibMedia PRIVATE LibPlatformFeatures)
endif()

if ("TestSystemFFmpeg.cpp" IN_LIST TEST_SOURCES)
    set_property(SOURCE TestSystemFFmpeg.cpp APPEND PROPERTY COMPILE_DEFINITIONS LADYBIRD_BUNDLED_LIBAVCODEC_PATH="${LADYBIRD_BUNDLED_LIBAVCODEC}")
endif()
