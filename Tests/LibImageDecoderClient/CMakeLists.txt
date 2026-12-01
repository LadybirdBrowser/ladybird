ladybird_test("TestImageDecoderClient.cpp" LibImageDecoderClient LIBS LibGfx LibImageDecoderClient LibIPC)
ladybird_test("TestImageDecoderService.cpp" LibImageDecoderClient LIBS imagedecoderservice LibGfx LibImageDecoders LibImageDecoderClient LibIPC LibThreading)
target_include_directories(TestImageDecoderService PRIVATE "${LADYBIRD_SOURCE_DIR}/Services" "${CMAKE_BINARY_DIR}/Services")
