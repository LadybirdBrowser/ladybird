/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The filter lists that the browser knows of. The user turns on those to use.

use super::ContentBlockerList;

struct BuiltInList {
    identifier: &'static str,
    name: &'static str,
    description: &'static str,
    url: &'static str,
}

const fn list(
    identifier: &'static str,
    name: &'static str,
    description: &'static str,
    url: &'static str,
) -> BuiltInList {
    BuiltInList {
        identifier,
        name,
        description,
        url,
    }
}

#[rustfmt::skip]
const GENERAL_LISTS: &[BuiltInList] = &[
    list("easyList", "EasyList", "Blocks advertising on English-language websites.", "https://easylist.to/easylist/easylist.txt"),
    list("easyPrivacy", "EasyPrivacy", "Blocks tracking scripts, pixels, and other tracking requests.", "https://easylist.to/easylist/easyprivacy.txt"),
    list("easyListCookie", "EasyList Cookie List", "Blocks cookie banners and other cookie notices.", "https://secure.fanboy.co.nz/fanboy-cookiemonster.txt"),
    list("fanboyAnnoyances", "Fanboy's Annoyance List", "Blocks pop-ups, social widgets, newsletters, and other annoyances.", "https://secure.fanboy.co.nz/fanboy-annoyance.txt"),
    list("fanboySocial", "Fanboy's Social Blocking List", "Blocks social media widgets and other social content.", "https://easylist.to/easylist/fanboy-social.txt"),
    list("adblockWarningRemoval", "Adblock Warning Removal List", "Blocks warnings aimed at people who use a content blocker.", "https://easylist-downloads.adblockplus.org/antiadblockfilters.txt"),
];

#[rustfmt::skip]
const LANGUAGE_LISTS: &[BuiltInList] = &[
    list("abpindo", "ABPindo", "Blocks advertising on Indonesian and Malaysian websites.", "https://raw.githubusercontent.com/heradhis/indonesianadblockrules/master/subscriptions/abpindo.txt"),
    list("abpvn", "ABPVN List", "Blocks advertising on Vietnamese websites.", "https://abpvn.com/filter/abpvn-IPl6HE.txt"),
    list("bulgarianList", "Bulgarian list", "Blocks advertising on Bulgarian websites.", "https://stanev.org/abp/adblock_bg.txt"),
    list("nordicFilters", "Dandelion Sprout's Nordic Filters", "Blocks advertising on Nordic-language websites.", "https://raw.githubusercontent.com/DandelionSprout/adfilt/master/NorwegianExperimentalList%20alternate%20versions/NordicFiltersABP-Inclusion.txt"),
    list("easyListChina", "EasyList China", "Blocks advertising on Chinese websites.", "https://easylist-downloads.adblockplus.org/easylistchina.txt"),
    list("easyListCzechAndSlovak", "EasyList Czech and Slovak", "Blocks advertising on Czech and Slovak websites.", "https://raw.githubusercontent.com/tomasko126/easylistczechandslovak/master/filters.txt"),
    list("easyListDutch", "EasyList Dutch", "Blocks advertising on Dutch websites.", "https://easylist-downloads.adblockplus.org/easylistdutch.txt"),
    list("easyListGermany", "EasyList Germany", "Blocks advertising on German websites.", "https://easylist.to/easylistgermany/easylistgermany.txt"),
    list("easyListHebrew", "EasyList Hebrew", "Blocks advertising on Hebrew-language websites.", "https://raw.githubusercontent.com/easylist/EasyListHebrew/master/EasyListHebrew.txt"),
    list("easyListItaly", "EasyList Italy", "Blocks advertising on Italian websites.", "https://easylist-downloads.adblockplus.org/easylistitaly.txt"),
    list("easyListLithuania", "EasyList Lithuania", "Blocks advertising on Lithuanian websites.", "https://raw.githubusercontent.com/EasyList-Lithuania/easylist_lithuania/master/easylistlithuania.txt"),
    list("easyListPolish", "EasyList Polish", "Blocks advertising on Polish websites.", "https://easylist-downloads.adblockplus.org/easylistpolish.txt"),
    list("easyListPortuguese", "EasyList Portuguese", "Blocks advertising on Portuguese-language websites.", "https://easylist-downloads.adblockplus.org/easylistportuguese.txt"),
    list("easyListSpanish", "EasyList Spanish", "Blocks advertising on Spanish-language websites.", "https://easylist-downloads.adblockplus.org/easylistspanish.txt"),
    list("indianList", "IndianList", "Blocks advertising on websites in languages of India and Sri Lanka.", "https://easylist-downloads.adblockplus.org/indianlist.txt"),
    list("koreanList", "KoreanList", "Blocks advertising on Korean websites.", "https://easylist-downloads.adblockplus.org/koreanlist.txt"),
    list("latvianList", "Latvian List", "Blocks advertising on Latvian websites.", "https://raw.githubusercontent.com/Latvian-List/adblock-latvian/master/lists/latvian-list.txt"),
    list("listeAR", "Liste AR", "Blocks advertising on Arabic websites.", "https://easylist-downloads.adblockplus.org/liste_ar.txt"),
    list("listeFR", "Liste FR", "Blocks advertising on French websites.", "https://easylist-downloads.adblockplus.org/liste_fr.txt"),
    list("roList", "ROList", "Blocks advertising on Romanian websites.", "https://zoso.ro/pages/rolist.txt"),
    list("ruAdList", "RU AdList", "Blocks advertising on Russian and Ukrainian websites.", "https://easylist-downloads.adblockplus.org/ruadlist.txt"),
];

pub fn built_in_lists() -> Vec<ContentBlockerList> {
    let of_category = |lists: &'static [BuiltInList], language_specific| {
        lists.iter().map(move |list| ContentBlockerList {
            identifier: list.identifier.to_owned(),
            name: list.name.to_owned(),
            description: list.description,
            url: Some(list.url.to_owned()),
            enabled: false,
            built_in: true,
            language_specific,
        })
    };
    of_category(GENERAL_LISTS, false)
        .chain(of_category(LANGUAGE_LISTS, true))
        .collect()
}
