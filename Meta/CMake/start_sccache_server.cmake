# Starts the server of the sccache at SCCACHE, unless one is running already.
execute_process(COMMAND "${SCCACHE}" --start-server OUTPUT_QUIET ERROR_QUIET)
