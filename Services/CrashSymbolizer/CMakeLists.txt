add_executable(CrashSymbolizer
    main.cpp
    SymbolFile.cpp
)

target_include_directories(CrashSymbolizer PRIVATE ${LADYBIRD_SOURCE_DIR}/Services/)
target_link_libraries(CrashSymbolizer PRIVATE LibCore LibMain LibSandbox)

set_target_properties(CrashSymbolizer PROPERTIES OUTPUT_NAME ladybird-symbolizer)
