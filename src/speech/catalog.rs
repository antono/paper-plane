//! The models of tinyasr that can be downloaded.
//!
//! The list is that of <https://huggingface.co/TelegramMessenger/TinyASR> at
//! [`REVISION`]: the sizes and the SHA-256 hashes are those of the compressed
//! files. A newer revision needs new hashes, and maybe a newer
//! `crates/tinyasr` that can read its files.

/// The revision of the repository the files are taken from.
const REVISION: &str = "7a22af6ecb5b28aab96afb92be6b528b079a4d7d";

/// A file of the repository, without the `.gz` it is compressed with there.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ModelFile {
    pub(crate) name: &'static str,
    /// The size of the compressed file in bytes.
    pub(crate) size: u64,
    /// The SHA-256 hash of the compressed file.
    pub(crate) sha256: &'static str,
}

impl ModelFile {
    pub(crate) fn url(&self) -> String {
        format!(
            "https://huggingface.co/TelegramMessenger/TinyASR/resolve/{REVISION}/models/{}.gz",
            self.name
        )
    }
}

/// A recognizer and the languages it knows.
#[derive(Debug)]
pub(crate) struct Model {
    /// The languages, separated with dashes; it names the model in the
    /// settings.
    pub(crate) id: &'static str,
    pub(crate) file: ModelFile,
}

impl Model {
    pub(crate) fn languages(&self) -> impl Iterator<Item = &'static str> {
        self.id.split('-')
    }

    /// The names of the languages, each in the language itself.
    pub(crate) fn title(&self) -> String {
        self.languages()
            .map(language_name)
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The files the model needs, those that all the models share included.
    pub(crate) fn files(&self) -> [ModelFile; 4] {
        [VAD, LANGUAGE_DETECTOR, PARAGRAPHS, self.file]
    }

    /// The size of the download in bytes.
    pub(crate) fn download_size(&self) -> u64 {
        self.files().iter().map(|file| file.size).sum()
    }
}

/// The model `id`.
pub(crate) fn model(id: &str) -> Option<&'static Model> {
    MODELS.iter().find(|model| model.id == id)
}

/// The model that knows the most of `locales` (as `ru_RU.UTF-8` or `ru`), the
/// first of which counts most.
pub(crate) fn model_for_locales<S: AsRef<str>>(locales: &[S]) -> &'static Model {
    let mut languages: Vec<&str> = Vec::new();
    for locale in locales {
        let code = locale
            .as_ref()
            .split(['_', '.', '@', '-'])
            .next()
            .unwrap_or_default();
        let code = if matches!(code, "nb" | "nn") {
            "no"
        } else {
            code
        };
        if !languages.contains(&code) {
            languages.push(code);
        }
    }
    let known = |model: &Model| -> Vec<bool> {
        languages
            .iter()
            .map(|code| model.languages().any(|language| language == *code))
            .collect()
    };
    // The first of the best ones: `max_by_key` gives the last.
    MODELS
        .iter()
        .rev()
        .max_by_key(|model| known(model))
        .unwrap_or(&MODELS[0])
}

/// Tells speech from silence and noise.
pub(super) const VAD: ModelFile = ModelFile {
    name: "silero_vad.onnx",
    size: 1936861,
    sha256: "4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13",
};
/// Finds out which language is spoken.
pub(super) const LANGUAGE_DETECTOR: ModelFile = ModelFile {
    name: "tinylid.bin",
    size: 3877996,
    sha256: "40237963d6012b31ac8a62a3efe887f0a1a1a07ed6dd99bf0b3e48b739029876",
};
/// Splits a long text into paragraphs.
pub(super) const PARAGRAPHS: ModelFile = ModelFile {
    name: "tinypar.tpar",
    size: 714826,
    sha256: "cc84c450dd4e4fd84932e09f1e4154cced22ce2026a2e949d26ceeca072a4d50",
};

pub(crate) static MODELS: &[Model] = &[
    Model {
        id: "en-es-it-pt",
        file: ModelFile {
            name: "en-es-it-pt.tzf",
            size: 32201841,
            sha256: "7f2dcfcf16abd076769291aff538afa48ae08697c1ec69b90c7b9896f28b2e20",
        },
    },
    Model {
        id: "en-ru-uk",
        file: ModelFile {
            name: "en-ru-uk.tzf",
            size: 33400935,
            sha256: "5215d4e6c90b9c119f1267862d83833ba5b6ea9c28c5df4ebefe4265e26f2f53",
        },
    },
    Model {
        id: "fr-de",
        file: ModelFile {
            name: "fr-de.tzf",
            size: 32274593,
            sha256: "bad824503ae2250abab9004e36e863746e540209e01200a2294314e185a6b226",
        },
    },
    Model {
        id: "am",
        file: ModelFile {
            name: "am.tzf",
            size: 36730123,
            sha256: "51a75b6df8bdc1b1d220015c5a9849499dfe63b8e1c59b7e9d4fa5777f6bb827",
        },
    },
    Model {
        id: "ar",
        file: ModelFile {
            name: "ar.tzf",
            size: 31288180,
            sha256: "ab77dcb6a17fd2b4b0d0ecf1534f6b1147ab28dbabcd6e5a4c4340bdd5eeb4e3",
        },
    },
    Model {
        id: "be",
        file: ModelFile {
            name: "be.tzf",
            size: 36771925,
            sha256: "550c75a2e67f7d9a8f9a294a30d174ea3d4e6823035ce7905581f034c406f744",
        },
    },
    Model {
        id: "bg-sr-hr-bs-sl-mk",
        file: ModelFile {
            name: "bg-sr-hr-bs-sl-mk.tzf",
            size: 36792910,
            sha256: "5a0818f88129b4ca15a6e5684901329a056661d9b8b8025d69ac8bb242d9d189",
        },
    },
    Model {
        id: "bn",
        file: ModelFile {
            name: "bn.tzf",
            size: 35834382,
            sha256: "acf676cdf33b97072f83224a5af7af105f1a4d86d7e448b6a4afc5d387cba791",
        },
    },
    Model {
        id: "el",
        file: ModelFile {
            name: "el.tzf",
            size: 35845004,
            sha256: "d3f8672c1908d2bcc34c92ee33b32ea89deea0c0e94559b923d5b4a7f3cc2361",
        },
    },
    Model {
        id: "en-fa",
        file: ModelFile {
            name: "en-fa.tzf",
            size: 30111631,
            sha256: "026ec5da9f9eede7619f2c18e1fe2766a389dd6368f998572d2edc7cb9e36411",
        },
    },
    Model {
        id: "en-km",
        file: ModelFile {
            name: "en-km.tzf",
            size: 30127841,
            sha256: "3c967ecf85208ef859f8610084df306b844f01a82f072aeda1413f960774d590",
        },
    },
    Model {
        id: "fa",
        file: ModelFile {
            name: "fa.tzf",
            size: 35815690,
            sha256: "88dce8f9af55e337f325834222808017fe5764a35e5a8ac52375b4779808e71f",
        },
    },
    Model {
        id: "gu-bn-pa-si-or-as",
        file: ModelFile {
            name: "gu-bn-pa-si-or-as.tzf",
            size: 38290793,
            sha256: "5199fb8981ed019731d7baa1b078043607814b9c10ee76f0ef741a4583d9c83d",
        },
    },
    Model {
        id: "he",
        file: ModelFile {
            name: "he.tzf",
            size: 37799563,
            sha256: "dcda824d137c690816796803af6dfccaab82beb3a1d9387e446803b12aa2d365",
        },
    },
    Model {
        id: "hi-mr-ur",
        file: ModelFile {
            name: "hi-mr-ur.tzf",
            size: 31845582,
            sha256: "e3e961db0dfb0fc7508b70015280a1e7aae97d5a458840ca08b7d475e59a94ed",
        },
    },
    Model {
        id: "hu-fi-et",
        file: ModelFile {
            name: "hu-fi-et.tzf",
            size: 37774766,
            sha256: "1a9748a89206e1dd0d34111d36e9c26e6ce81118da9258287601adcaaebca353",
        },
    },
    Model {
        id: "id-ms",
        file: ModelFile {
            name: "id-ms.tzf",
            size: 31307736,
            sha256: "5f4dc3a9a59b4ffbac3dfcef3cbd487c1859cb3967f38c1400e7a85230ae7eac",
        },
    },
    Model {
        id: "ja",
        file: ModelFile {
            name: "ja.tzf",
            size: 38764152,
            sha256: "a45ae9ceefd835f445129186d305162ee40a2c7603b2c8bd762e4a51cbb303d7",
        },
    },
    Model {
        id: "ka-hy",
        file: ModelFile {
            name: "ka-hy.tzf",
            size: 36813389,
            sha256: "28977ea8f4dae34968e1bc8f717dc8c34773fdbad97e5991c4fa369e22e5d73b",
        },
    },
    Model {
        id: "kk-ky",
        file: ModelFile {
            name: "kk-ky.tzf",
            size: 37766858,
            sha256: "9af0bc3bb49824d7c5e02a9f81118b19d5d8984af75479a8ab18e8e0ccc7bd12",
        },
    },
    Model {
        id: "ko",
        file: ModelFile {
            name: "ko.tzf",
            size: 37771646,
            sha256: "90628502ceb88b0d06f7d47a0d01f2a2c5be7ff5df940050c8a58837396a24f0",
        },
    },
    Model {
        id: "ku",
        file: ModelFile {
            name: "ku.tzf",
            size: 36787158,
            sha256: "142e1985f19571e75761fecd7d40d27d67f6c21090e4245cdebbb28205b08ae8",
        },
    },
    Model {
        id: "lt-lv",
        file: ModelFile {
            name: "lt-lv.tzf",
            size: 36807639,
            sha256: "908d833e27a77289c20ff114b9567e45836d33eb7b79af037df649906b7d6991",
        },
    },
    Model {
        id: "mn",
        file: ModelFile {
            name: "mn.tzf",
            size: 36715471,
            sha256: "4ad0c074a4996f2e7de27a96504b5967fb53dc218b1c701c7c7b34d87f50f295",
        },
    },
    Model {
        id: "my",
        file: ModelFile {
            name: "my.tzf",
            size: 35838550,
            sha256: "d0deec7b8c745e5f66424c3b98e745d300b0c5f881372a040216dfcbdffda7ce",
        },
    },
    Model {
        id: "nl-sv-no-da-is-af",
        file: ModelFile {
            name: "nl-sv-no-da-is-af.tzf",
            size: 38278216,
            sha256: "f3953e13b986071c11fc333ae6d9ca973fc0a67e9364fb5203e4ac7082e8d234",
        },
    },
    Model {
        id: "pl-cs-sk",
        file: ModelFile {
            name: "pl-cs-sk.tzf",
            size: 31813763,
            sha256: "66ecf9a7b787e9dc77e8b1eb56357e38f309101ea8c531825b34961f8da891fd",
        },
    },
    Model {
        id: "ro-sq",
        file: ModelFile {
            name: "ro-sq.tzf",
            size: 36809390,
            sha256: "3ded1e7a2330cf38ebabbf1521d90f91ab6f3c32fbf01be009910fc190546d91",
        },
    },
    Model {
        id: "ta-te-kn-ml",
        file: ModelFile {
            name: "ta-te-kn-ml.tzf",
            size: 38749394,
            sha256: "650a602c38c3472f0edc7aed79419fa059dc1b8887dc2e49e2333503add04853",
        },
    },
    Model {
        id: "tg",
        file: ModelFile {
            name: "tg.tzf",
            size: 36742394,
            sha256: "362f72d70df36b7c7dfeb78b440165d2c3035468dcb39eed0997aa371ebe2f69",
        },
    },
    Model {
        id: "th-lo",
        file: ModelFile {
            name: "th-lo.tzf",
            size: 36804870,
            sha256: "0293cfe94a3a344c308365e348570427d6436f7bcc737da961d69eedc4c2b7d8",
        },
    },
    Model {
        id: "tk",
        file: ModelFile {
            name: "tk.tzf",
            size: 36778359,
            sha256: "17c8a03f92f6a80f3d20536fea81b685b8fe801f7b2226c767cf0f27fb27c967",
        },
    },
    Model {
        id: "tr-az",
        file: ModelFile {
            name: "tr-az.tzf",
            size: 31313496,
            sha256: "8c24de3262e4615cb0734a32be7ebf9e48eaddf60d9a9bfd4f95d16bb0691a78",
        },
    },
    Model {
        id: "tt-ba",
        file: ModelFile {
            name: "tt-ba.tzf",
            size: 37754681,
            sha256: "3417ec872ce7cd9fff0935534a01d788d05b66d5c3e1b6c84f2b46d020442052",
        },
    },
    Model {
        id: "uz",
        file: ModelFile {
            name: "uz.tzf",
            size: 34192838,
            sha256: "28593eb4d94907077162a508c3953913e25ee1ae7e1c49888812e86e4a955546",
        },
    },
    Model {
        id: "vi",
        file: ModelFile {
            name: "vi.tzf",
            size: 36794068,
            sha256: "57435cb0ccc03aabd571b15fe550dcb5474f7abc75d4e7f541aaa7d5cf6d25fe",
        },
    },
    Model {
        id: "yue",
        file: ModelFile {
            name: "yue.tzf",
            size: 39728127,
            sha256: "8e7cce5aed5c546930259bb7f0eb5073b72194c2a403775b5b30e00c32fec29e",
        },
    },
    Model {
        id: "zh",
        file: ModelFile {
            name: "zh.tzf",
            size: 37248428,
            sha256: "533cd1ccf30fc6f4e0308dfa81f80f0323bacc51a927c1850a24e7a8e176bb59",
        },
    },
];

/// The name of the language `code` in the language itself. A code with a variant
/// (`uz-Cyrl`) keeps the variant.
pub(crate) fn language_name(code: &str) -> String {
    let (base, variant) = match code.split_once(['-', '_']) {
        Some((base, variant)) => (base, Some(variant)),
        None => (code, None),
    };
    let name = match base {
        "af" => "Afrikaans",
        "am" => "አማርኛ",
        "ar" => "العربية",
        "as" => "অসমীয়া",
        "az" => "Azərbaycanca",
        "ba" => "Башҡортса",
        "be" => "Беларуская",
        "bg" => "Български",
        "bn" => "বাংলা",
        "bs" => "Bosanski",
        "cs" => "Čeština",
        "da" => "Dansk",
        "de" => "Deutsch",
        "el" => "Ελληνικά",
        "en" => "English",
        "es" => "Español",
        "et" => "Eesti",
        "fa" => "فارسی",
        "fi" => "Suomi",
        "fr" => "Français",
        "gu" => "ગુજરાતી",
        "he" => "עברית",
        "hi" => "हिन्दी",
        "hr" => "Hrvatski",
        "hu" => "Magyar",
        "hy" => "Հայերեն",
        "id" => "Bahasa Indonesia",
        "is" => "Íslenska",
        "it" => "Italiano",
        "ja" => "日本語",
        "ka" => "ქართული",
        "kk" => "Қазақша",
        "km" => "ខ្មែរ",
        "kn" => "ಕನ್ನಡ",
        "ko" => "한국어",
        "ku" => "Kurdî",
        "ky" => "Кыргызча",
        "lo" => "ລາວ",
        "lt" => "Lietuvių",
        "lv" => "Latviešu",
        "mk" => "Македонски",
        "ml" => "മലയാളം",
        "mn" => "Монгол",
        "mr" => "मराठी",
        "ms" => "Bahasa Melayu",
        "my" => "မြန်မာ",
        "nl" => "Nederlands",
        "no" => "Norsk",
        "or" => "ଓଡ଼ିଆ",
        "pa" => "ਪੰਜਾਬੀ",
        "pl" => "Polski",
        "pt" => "Português",
        "ro" => "Română",
        "ru" => "Русский",
        "si" => "සිංහල",
        "sk" => "Slovenčina",
        "sl" => "Slovenščina",
        "sq" => "Shqip",
        "sr" => "Српски",
        "sv" => "Svenska",
        "ta" => "தமிழ்",
        "te" => "తెలుగు",
        "tg" => "Тоҷикӣ",
        "th" => "ไทย",
        "tk" => "Türkmençe",
        "tr" => "Türkçe",
        "tt" => "Татарча",
        "uk" => "Українська",
        "ur" => "اردو",
        "uz" => "Oʻzbekcha",
        "vi" => "Tiếng Việt",
        "yue" => "粵語",
        "zh" => "中文",
        _ => base,
    };
    match variant {
        Some(variant) => format!("{name} ({variant})"),
        None => name.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_catalog_is_complete() {
        for model in MODELS {
            assert_eq!(model.file.name, format!("{}.tzf", model.id));
            for language in model.languages() {
                assert_ne!(language_name(language), language, "{language} has no name");
            }
            for file in model.files() {
                assert_eq!(file.sha256.len(), 64, "{}", file.name);
                assert!(file.size > 0);
                assert!(file.url().ends_with(&format!("/{}.gz", file.name)));
            }
            assert!(std::ptr::eq(super::model(model.id).unwrap(), model));
        }
        assert_eq!(language_name("uz-Cyrl"), "Oʻzbekcha (Cyrl)");
    }

    #[test]
    fn the_model_follows_the_locale() {
        let id = |locales: &[&str]| model_for_locales(locales).id;
        assert_eq!(id(&["ru_RU.UTF-8", "ru", "C"]), "en-ru-uk");
        assert_eq!(id(&["en_US", "en", "C"]), "en-es-it-pt");
        // The second language decides between the models of the first.
        assert_eq!(id(&["en_GB", "uk_UA", "C"]), "en-ru-uk");
        assert_eq!(id(&["de_AT@euro", "en"]), "fr-de");
        assert_eq!(id(&["nb_NO"]), "nl-sv-no-da-is-af");
        assert_eq!(id(&["C"]), MODELS[0].id);
        assert_eq!(id(&[]), MODELS[0].id);
    }
}
