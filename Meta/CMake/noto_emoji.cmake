include(${CMAKE_CURRENT_LIST_DIR}/utils.cmake)

set(noto_emoji_revision "8998f5dd683424a73e2314a8c1f1e359c19e8742")
set(noto_emoji_url "https://raw.githubusercontent.com/googlefonts/noto-emoji/${noto_emoji_revision}/fonts")
set(noto_emoji_dir "${LADYBIRD_CACHE_DIR}/NotoEmoji/${noto_emoji_revision}")
set(NOTO_EMOJI_FONT "${noto_emoji_dir}/Noto-COLRv1.ttf")
set(NOTO_EMOJI_LICENSE "${noto_emoji_dir}/LICENSE")

download_file("${noto_emoji_url}/Noto-COLRv1.ttf" "${NOTO_EMOJI_FONT}" SHA256 "0ae57fe58645638523ba35f388d93739d292539a9acb84df5700c81b1e1a28d2")
download_file("${noto_emoji_url}/LICENSE" "${NOTO_EMOJI_LICENSE}" SHA256 "6a73f9541c2de74158c0e7cf6b0a58ef774f5a780bf191f2d7ec9cc53efe2bf2")
