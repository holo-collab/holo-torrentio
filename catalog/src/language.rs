//! Reads the languages a Torrentio version's text marks: its flag marks and the usual words and
//! tags of release names. Pure text in, facts out; it never guesses, so a version that marks
//! nothing gets no languages and an `unknown` audio kind.

/// What a version's text says about its languages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanguageMarks {
    /// Spoken languages, ISO 639-1 codes, sorted.
    pub languages: Vec<String>,
    /// Subtitle languages, ISO 639-1 codes, sorted.
    pub sub_languages: Vec<String>,
    /// `single`, `dual`, `multi` or `unknown`.
    pub audio: &'static str,
}

/// Whole words and tags (lower case) of release names, and the language each means.
const WORDS: &[(&str, &str)] = &[
    ("english", "en"), ("eng", "en"),
    ("french", "fr"), ("francais", "fr"), ("français", "fr"), ("fre", "fr"), ("fra", "fr"), ("truefrench", "fr"),
    ("vf", "fr"), ("vf2", "fr"), ("vff", "fr"), ("vfq", "fr"), ("vfi", "fr"), ("vfb", "fr"),
    ("italian", "it"), ("italiano", "it"), ("ita", "it"),
    ("german", "de"), ("deutsch", "de"), ("ger", "de"), ("deu", "de"),
    ("spanish", "es"), ("espanol", "es"), ("español", "es"), ("castellano", "es"), ("latino", "es"), ("spa", "es"), ("esp", "es"),
    ("russian", "ru"), ("rus", "ru"),
    ("japanese", "ja"), ("jpn", "ja"), ("jap", "ja"), ("japones", "ja"), ("japonés", "ja"),
    ("portuguese", "pt"), ("portugues", "pt"), ("português", "pt"), ("ptbr", "pt"), ("ptpt", "pt"), ("por", "pt"), ("dublado", "pt"),
    ("korean", "ko"), ("kor", "ko"),
    ("chinese", "zh"), ("mandarin", "zh"), ("cantonese", "zh"),
    ("hindi", "hi"), ("hin", "hi"),
    ("arabic", "ar"), ("ara", "ar"),
    ("polish", "pl"), ("polski", "pl"), ("pol", "pl"), ("lektor", "pl"),
    ("turkish", "tr"),
    ("ukrainian", "uk"), ("ukr", "uk"),
    ("dutch", "nl"), ("nld", "nl"),
    ("swedish", "sv"), ("swe", "sv"),
];

/// Two-letter tags taken only when written in capitals (`FR`, `[ES-EN]`): lower case ones are
/// ordinary words (`it`, `de`, `es`).
const CAPITAL_TAGS: &[&str] = &["en", "fr", "es", "pl", "nl", "tr", "ru", "pt", "ja", "ko"];

/// Two-letter tags also taken in lower case right after a subtitle word (`subs it de`).
const SUB_RUN_TAGS: &[&str] = &["en", "fr", "es", "pl", "nl", "tr", "ru", "pt", "ja", "ko", "it", "de", "zh", "hi", "ar", "uk", "sv"];

/// Regional-indicator flags to the language written there.
const FLAGS: &[(&str, &str)] = &[
    ("GB", "en"), ("US", "en"), ("RU", "ru"), ("FR", "fr"), ("ES", "es"), ("MX", "es"), ("IT", "it"), ("PT", "pt"), ("BR", "pt"),
    ("DE", "de"), ("JP", "ja"), ("KR", "ko"), ("CN", "zh"), ("TW", "zh"), ("HK", "zh"), ("IN", "hi"), ("SA", "ar"), ("PL", "pl"),
    ("TR", "tr"), ("UA", "uk"), ("NL", "nl"), ("SE", "sv"), ("NO", "no"), ("DK", "da"), ("FI", "fi"), ("CZ", "cs"), ("GR", "el"),
    ("HU", "hu"), ("HR", "hr"), ("TH", "th"), ("IL", "he"), ("ID", "id"), ("VN", "vi"), ("RO", "ro"), ("BG", "bg"), ("RS", "sr"),
    ("MY", "ms"),
];

/// Words that start a run of subtitle languages.
fn is_sub_word(t: &str) -> bool {
    matches!(t, "sub" | "subs" | "subbed" | "subtitle" | "subtitles" | "subtitled" | "softsub" | "softsubs" | "hardsub" | "hardsubs" | "subtitulado" | "subtitulos" | "legendas" | "legendado" | "napisy")
}

struct Token {
    lower: String,
    /// Written in capitals (and has a letter).
    capitals: bool,
    /// A plus sign stood right before it ("ENG+subs").
    plus_before: bool,
}

fn tokens(text: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut plus = false;
    let flush = |word: &mut String, out: &mut Vec<Token>, plus: &mut bool| {
        if !word.is_empty() {
            out.push(Token {
                lower: word.to_lowercase(),
                capitals: word.chars().any(char::is_alphabetic) && !word.chars().any(char::is_lowercase),
                plus_before: *plus,
            });
            word.clear();
            *plus = false;
        }
    };
    for c in text.chars() {
        if c.is_alphanumeric() {
            word.push(c);
        } else {
            flush(&mut word, &mut out, &mut plus);
            if c == '+' {
                plus = true;
            } else if !c.is_whitespace() && c != '-' {
                plus = false;
            }
            // a closing bracket ends a run of subtitle languages: "[Napisy PL][Eng]"
            if c == ']' || c == '\n' {
                out.push(Token { lower: c.to_string(), capitals: false, plus_before: false });
            }
        }
    }
    flush(&mut word, &mut out, &mut plus);
    out
}

fn word_language(lower: &str) -> Option<&'static str> {
    WORDS.iter().find(|(w, _)| *w == lower).map(|(_, l)| *l)
}

/// The language a token means as a spoken-language mark (`next` is the token after it).
fn spoken(t: &Token, next: Option<&Token>) -> Option<&'static str> {
    if let Some(l) = word_language(&t.lower) {
        return Some(l);
    }
    if t.lower == "pt" && next.is_some_and(|n| n.lower == "br" || n.lower == "pt") {
        return Some("pt");
    }
    if t.lower.len() == 2 && t.capitals {
        return CAPITAL_TAGS.iter().find(|c| **c == t.lower).copied();
    }
    None
}

/// The language a token means right after a subtitle word.
fn in_sub_run(t: &Token, next: Option<&Token>) -> Option<&'static str> {
    spoken(t, next).or_else(|| SUB_RUN_TAGS.iter().find(|c| **c == t.lower).copied())
}

fn flag_languages(text: &str) -> Vec<&'static str> {
    let chars: Vec<char> = text.chars().collect();
    let letter = |c: char| ('\u{1F1E6}'..='\u{1F1FF}').contains(&c).then(|| (b'A' + (c as u32 - 0x1F1E6) as u8) as char);
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < chars.len() {
        if let (Some(a), Some(b)) = (letter(chars[i]), letter(chars[i + 1])) {
            let code: String = [a, b].iter().collect();
            if let Some((_, l)) = FLAGS.iter().find(|(c, _)| *c == code) {
                out.push(*l);
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

fn add(list: &mut Vec<String>, code: &str) {
    if !list.iter().any(|c| c == code) {
        list.push(code.to_string());
    }
}

/// Reads one version: [title] is Torrentio's whole text (release name lines, the stats line with
/// the `👤` mark, and the last line with its words and flags), [filename] the file's own name (may be empty).
pub fn language_marks(title: &str, filename: &str) -> LanguageMarks {
    let lines: Vec<&str> = title.lines().collect();
    let stats = lines.iter().position(|l| l.contains('👤'));
    let mut words = String::new();
    for (n, l) in lines.iter().enumerate() {
        if Some(n) != stats {
            words.push_str(l);
            words.push('\n');
        }
    }
    words.push_str(filename);
    let flags = flag_languages(title);

    let toks = tokens(&words);
    // spoken marks with the token they came from, so a "sub" right after can take one back
    let mut spoken_marks: Vec<(usize, &'static str)> = Vec::new();
    let mut subs: Vec<&'static str> = Vec::new();
    let (mut dual, mut multi_audio, mut multi_sub, mut dubbed) = (false, false, false, false);
    let mut i = 0;
    while i < toks.len() {
        let t = &toks[i];
        let next = toks.get(i + 1);
        let w = t.lower.as_str();
        if is_sub_word(w) {
            if w == "legendado" {
                subs.push("pt");
            }
            let mut j = i + 1;
            let mut run = Vec::new();
            // "[Multiple Subtitle] [ENG][POR-BR]": a declared list of subtitles runs on past brackets
            let list = i > 0 && matches!(toks[i - 1].lower.as_str(), "multi" | "multiple");
            while let Some(x) = toks.get(j) {
                // "and", and the region after a language (POR-BR, SPA-LA)
                if matches!(x.lower.as_str(), "and" | "br" | "la" | "419" | "latam") || (list && x.lower == "]") {
                    j += 1;
                } else if let Some(l) = in_sub_run(x, toks.get(j + 1)) {
                    run.push(l);
                    j += 1;
                } else {
                    break;
                }
            }
            if !run.is_empty() {
                subs.extend(run);
                i = j;
                continue;
            }
            // "Eng Subs", "nl subs": the language just before is the subtitle language (not after a plus: "ENG+subs")
            if i > 0 && !t.plus_before {
                let p = &toks[i - 1];
                let lower_code = p.lower.len() == 2 && !matches!(p.lower.as_str(), "it" | "de") && SUB_RUN_TAGS.contains(&p.lower.as_str());
                if let Some(l) = spoken(p, Some(t)).or(if lower_code { in_sub_run(p, Some(t)) } else { None }) {
                    spoken_marks.retain(|(at, _)| *at != i - 1);
                    subs.push(l);
                }
            }
            i += 1;
            continue;
        }
        match w {
            "esub" | "esubs" => subs.push("en"),
            "msub" | "msubs" | "multisub" | "multisubs" => multi_sub = true,
            "vostfr" => subs.push("fr"),
            "dual" | "dualaudio" | "2audio" => {
                if !next.is_some_and(|n| matches!(n.lower.as_str(), "layer" | "core" | "link" | "sub" | "subs" | "subtitle" | "subtitles")) {
                    dual = true;
                }
            }
            "multi" | "multiple" | "multiaudio" | "multilang" | "multilanguage" | "multidub" => {
                let sub_next = next.is_some_and(|n| matches!(n.lower.as_str(), "sub" | "subs" | "subtitle" | "subtitles"));
                if sub_next {
                    // the sub word itself starts the run of languages that follow
                    multi_sub = true;
                    i += 1;
                    continue;
                }
                // "Multiple" alone is just a word
                if w != "multiple" {
                    multi_audio = true;
                }
            }
            "dubbed" | "dub" | "dubbing" => dubbed = true,
            _ => {
                // "engsub", "korsub": a language written into the sub word
                let by_suffix = w
                    .strip_suffix("subs")
                    .or_else(|| w.strip_suffix("sub"))
                    .filter(|p| !p.is_empty())
                    .and_then(|p| word_language(p).or_else(|| (p.len() == 2).then(|| SUB_RUN_TAGS.iter().find(|c| **c == p).copied()).flatten()))
                    .or_else(|| w.strip_prefix("subs").or_else(|| w.strip_prefix("sub")).filter(|r| r.len() >= 3).and_then(word_language));
                if let Some(l) = by_suffix {
                    subs.push(l);
                } else if let Some(l) = spoken(t, next) {
                    spoken_marks.push((i, l));
                }
            }
        }
        i += 1;
    }

    let mut audio_langs: Vec<String> = Vec::new();
    for (_, l) in &spoken_marks {
        add(&mut audio_langs, l);
    }
    let mut sub_langs: Vec<String> = Vec::new();
    for l in &subs {
        add(&mut sub_langs, l);
    }
    // Flags carry no word for "audio" or "subtitle". A language the name marks only as subtitles
    // is a subtitle language; a version that says only "Multi Subs" says nothing about its audio.
    let audio_evidence = !audio_langs.is_empty() || dual || multi_audio || dubbed;
    let mut languages = audio_langs.clone();
    if multi_sub && !audio_evidence {
        for l in &flags {
            add(&mut sub_langs, l);
        }
    } else {
        for l in &flags {
            let only_sub = sub_langs.iter().any(|s| s == l) && !audio_langs.iter().any(|a| a == l);
            if !only_sub {
                add(&mut languages, l);
            }
        }
    }
    languages.sort();
    sub_langs.sort();
    let audio = if multi_audio {
        "multi"
    } else if dual {
        if languages.len() >= 3 { "multi" } else { "dual" }
    } else {
        match languages.len() {
            0 => "unknown",
            1 => "single",
            2 => "dual",
            _ => "multi",
        }
    };
    LanguageMarks { languages, sub_languages: sub_langs, audio }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (title text as Torrentio writes it, file name, languages, sub languages, audio)
    type Case = (&'static str, &'static str, &'static [&'static str], &'static [&'static str], &'static str);

    const CASES: &[Case] = &[
        // nothing marked: never guess
        ("Some.Film.2010.720p.HDTV.x264-GRP\n👤 3 💾 1.2 GB ⚙️ SiteA", "", &[], &[], "unknown"),
        ("Some Film 2010 1080p BluRay x265 10bit AAC 5.1\n👤 0 💾 3 GB ⚙️ SiteA", "", &[], &[], "unknown"),
        // Torrentio's flag marks
        ("Some Film [2013 BDRip 1080p]\n👤 103 💾 11.6 GB ⚙️ SiteB\n🇷🇺", "", &["ru"], &[], "single"),
        ("Some Film [2013 BDRip 1080p]\n👤 5 💾 1 GB ⚙️ SiteB\n🇬🇧 / 🇮🇹", "", &["en", "it"], &[], "dual"),
        ("Some Film [2013 WEB 1080p]\n👤 5 💾 1 GB ⚙️ SiteB\n🇬🇧 / 🇷🇺 / 🇺🇦", "", &["en", "ru", "uk"], &[], "multi"),
        ("Some Film 1080p\n👤 5 💾 1 GB ⚙️ SiteB\n🇲🇽", "", &["es"], &[], "single"),
        ("Some Film 1080p\n👤 5 💾 1 GB ⚙️ SiteB\n🇪🇸 / 🇲🇽", "", &["es"], &[], "single"),
        ("Some Film 1080p\n👤 5 💾 1 GB ⚙️ SiteB\n🇰🇷 / 🇯🇵", "", &["ja", "ko"], &[], "dual"),
        // label words with flags
        ("Made Up Show S01 1080p\n👤 9 💾 2 GB ⚙️ NyaaSi\nDubbed / Dual Audio / 🇬🇧", "", &["en"], &[], "dual"),
        ("Made Up Show S01 1080p\n👤 9 💾 2 GB ⚙️ NyaaSi\nDual Audio / 🇬🇧 / 🇮🇳", "", &["en", "hi"], &[], "dual"),
        ("Made Up Show S01 1080p\n👤 9 💾 2 GB ⚙️ NyaaSi\nMulti Audio / 🇫🇷", "", &["fr"], &[], "multi"),
        ("Made Up Show S01 [BD 1080p][Dual-Audio]\n👤 9 💾 2 GB ⚙️ NyaaSi\nDubbed / Dual Audio", "", &[], &[], "dual"),
        ("Made Up Show S01 1080p\n👤 9 💾 2 GB ⚙️ NyaaSi\nDubbed", "", &[], &[], "unknown"),
        // "Dual Audio" with no languages named
        ("Made Up Film 2016 1080p DUAL WEB-DL HEVC x265 5 1-GRP\n👤 1 💾 2 GB ⚙️ X", "", &[], &[], "dual"),
        ("Made Up Film (1080p) (BDRip) (Dual Audio)\n👤 1 💾 2 GB ⚙️ X", "", &[], &[], "dual"),
        ("Made Up Film [2160p][HEVC][Dual-Audio]\n👤 1 💾 2 GB ⚙️ X", "", &[], &[], "dual"),
        ("Made Up Film 1080p 2Audio x265\n👤 1 💾 2 GB ⚙️ X", "", &[], &[], "dual"),
        // multi
        ("Made Up Show S01 MULTi 2160p WEBRip x265 AC3 5.1-GRP\n👤 1 💾 2 GB ⚙️ X\nMulti Audio", "", &[], &[], "multi"),
        ("Made Up Film (1994) PAL DD5.1 Multi DVDR\n👤 1 💾 2 GB ⚙️ X", "", &[], &[], "multi"),
        ("Made Up Film 2013 MULTiAUDiO 1080p\n👤 1 💾 2 GB ⚙️ X", "", &[], &[], "multi"),
        ("Made Up Show [1080p][x265][MULTI-AUDIO-SUBS]\n👤 1 💾 2 GB ⚙️ X", "", &[], &[], "multi"),
        // subtitles are not audio
        ("Made Up Film 2013 MULTiSubs 720p BluRay DTS x264-GRP\n👤 1 💾 2 GB ⚙️ X\nMulti Subs", "", &[], &[], "unknown"),
        ("Made Up Film 1080p Multi.Subs.AAC.Web.x265-GRP\n👤 1 💾 2 GB ⚙️ X\nMulti Subs / 🇬🇧 / 🇮🇹 / 🇳🇴", "", &[], &["en", "it", "no"], "unknown"),
        ("Made Up Show [1080p][BATCH][Multiple Subtitle] [ENG][POR-BR][SPA-LA][FRE]\n👤 1 💾 2 GB ⚙️ X\nMulti Subs / 🇬🇧 / 🇵🇹 / 🇪🇸 / 🇫🇷", "", &[], &["en", "es", "fr", "pt"], "unknown"),
        ("Made Up Film [BD 2160p][Dual-Audio][Multi-Subs]\n👤 1 💾 2 GB ⚙️ X\nDubbed / Multi Subs / Dual Audio", "", &[], &[], "dual"),
        ("Made Up Film 720p BluRay x264 Dual Audio [Hindi 2.0 - English 2.0] ESub\n👤 1 💾 2 GB ⚙️ X\nDual Audio / 🇬🇧 / 🇮🇳", "", &["en", "hi"], &["en"], "dual"),
        ("Made Up Film [Org DD 5.1 Hindi DD 5.1 English] MSubs\n👤 1 💾 2 GB ⚙️ X\nMulti Subs / 🇬🇧 / 🇮🇳", "", &["en", "hi"], &[], "dual"),
        ("Made Up Film (2019) [ENG Subs] - 480p - GRP\n👤 1 💾 2 GB ⚙️ X", "", &[], &["en"], "unknown"),
        ("Made Up Show S01 1080p NL Subs DD5.1\n👤 1 💾 2 GB ⚙️ X\n🇳🇱", "", &[], &["nl"], "unknown"),
        ("Made Up Film 2016 hdrip 720p HC eng sub AAC x264\n👤 1 💾 2 GB ⚙️ X", "", &[], &["en"], "unknown"),
        ("Made Up Show EngSub\n👤 1 💾 2 GB ⚙️ X", "", &[], &["en"], "unknown"),
        ("Made Up Film HDrip 720p aac x264 English hardsub\n👤 1 💾 2 GB ⚙️ X", "", &[], &["en"], "unknown"),
        ("Made Up Film (2019) BluRay 1080p [Hindi-Sub] x264\n👤 1 💾 2 GB ⚙️ X\n🇰🇷 / 🇮🇳", "", &["ko"], &["hi"], "single"),
        // subtitled French
        ("Made Up Show 01 - VOSTFR Bluray 1080p\n👤 1 💾 2 GB ⚙️ X\n🇫🇷", "", &[], &["fr"], "unknown"),
        ("Made Up Film 2021 VOSTFR FANSUB 1080p HDRip x264-GRP\n👤 1 💾 2 GB ⚙️ X\n🇫🇷", "", &[], &["fr"], "unknown"),
        ("Made Up Film (2001) MULTi-FRENCH/VOSTFR 1080p 10bits BluRay x265\n👤 1 💾 2 GB ⚙️ X\nDubbed / Multi Audio / 🇫🇷", "", &["fr"], &["fr"], "multi"),
        ("Made Up Film 2019 MULTi VFF 1080p HEVC DTS\n👤 1 💾 2 GB ⚙️ X\nMulti Audio / 🇫🇷", "", &["fr"], &[], "multi"),
        ("Made Up Film 2021 TRUEFRENCH 720p\n👤 1 💾 2 GB ⚙️ X", "", &["fr"], &[], "single"),
        ("Made Up Film 2021 VF2 1080p\n👤 1 💾 2 GB ⚙️ X", "", &["fr"], &[], "single"),
        // audio then subtitle runs
        ("Made Up Collection [SD.H265.AC3.ITA.JAP.SUB.ITA][576p][BDRip]\n👤 1 💾 2 GB ⚙️ X\n🇮🇹", "", &["it", "ja"], &["it"], "dual"),
        ("Made Up Film - 400p x265 aac 5.1 ITA ENG JAP sub ITA ENG BDrip\n👤 1 💾 2 GB ⚙️ X\n🇬🇧 / 🇮🇹", "", &["en", "it", "ja"], &["en", "it"], "multi"),
        ("Made Up Film 2019.KOR.sub.iTA.BRRip.x264-[WEB]\n👤 1 💾 2 GB ⚙️ X\n🇮🇹 / 🇰🇷", "", &["ko"], &["it"], "single"),
        ("Made Up Film 1080p.H264.DTS-HD-MA.Ac3.Ita.FLAC.Jap.Eng.Sub.Ita.Eng [EXTRA]\n👤 1 💾 2 GB ⚙️ X\n🇬🇧 / 🇮🇹", "", &["en", "it", "ja"], &["en", "it"], "multi"),
        ("Made Up Film [BluRay 1080p - REPACK - SUBS: FR EN ES]\n👤 1 💾 2 GB ⚙️ X\n🇬🇧 / 🇪🇸 / 🇫🇷", "", &[], &["en", "es", "fr"], "unknown"),
        // words of the big languages
        ("Made Up Film (2021) iTALiAN ENG WEBDLMux 2160p x265\n👤 1 💾 2 GB ⚙️ X\n🇬🇧 / 🇮🇹", "", &["en", "it"], &[], "dual"),
        ("Made Up Film The.Matrix-Like.2021.GER.1080p\n👤 1 💾 2 GB ⚙️ X", "", &["de"], &[], "single"),
        ("Made Up Film 2021 [2160p] [HDR] [ger eng] [GRP]\n👤 1 💾 2 GB ⚙️ X\n🇬🇧 / 🇩🇪", "", &["de", "en"], &[], "dual"),
        ("Made Up Film 2021 Deutsch 720p\n👤 1 💾 2 GB ⚙️ X", "", &["de"], &[], "single"),
        ("Made Up Film [BluRau Rip][AC3 5.1 Español Castellano][2013]\n👤 1 💾 2 GB ⚙️ X\n🇪🇸", "", &["es"], &[], "single"),
        ("Made Up Film 720p Latino/Japones\n👤 1 💾 2 GB ⚙️ X\n🇲🇽", "", &["es", "ja"], &[], "dual"),
        ("Made Up Film 2021 SPA 1080p\n👤 1 💾 2 GB ⚙️ X", "", &["es"], &[], "single"),
        ("Made Up Film 1080p RUS 720p\n👤 1 💾 2 GB ⚙️ X", "", &["ru"], &[], "single"),
        ("Made Up Film [JPN-ENG] 2013 1080p\n👤 1 💾 2 GB ⚙️ X", "", &["en", "ja"], &[], "dual"),
        ("Made Up Film [Hindi Dub] 400p WEB-DL\n👤 1 💾 2 GB ⚙️ X\n🇮🇳", "", &["hi"], &[], "single"),
        ("Made Up Film 2001 Korean 1080p\n👤 1 💾 2 GB ⚙️ X", "", &["ko"], &[], "single"),
        ("Made Up Film 2001 Chinese 1080p\n👤 1 💾 2 GB ⚙️ X", "", &["zh"], &[], "single"),
        ("Made Up Film 2001 Arabic 1080p\n👤 1 💾 2 GB ⚙️ X\n🇸🇦", "", &["ar"], &[], "single"),
        ("Made Up Film 2001 Polish 1080p\n👤 1 💾 2 GB ⚙️ X", "", &["pl"], &[], "single"),
        ("Made Up Film 2001 Turkish 1080p\n👤 1 💾 2 GB ⚙️ X", "", &["tr"], &[], "single"),
        ("Made Up Film PL 2160p DD 5.1 ~ Lektor i Napisy PL\n👤 1 💾 2 GB ⚙️ X\n🇵🇱", "", &["pl"], &["pl"], "single"),
        ("Made Up Show Sezon 01 720p WEB-DL [Lektor PL]\n👤 1 💾 2 GB ⚙️ X\n🇵🇱", "", &["pl"], &[], "single"),
        ("Made Up Film PT-BR 1080p\n👤 1 💾 2 GB ⚙️ X\n🇵🇹", "", &["pt"], &[], "single"),
        ("Made Up Film 2014 BluRay 720p Dublado\n👤 1 💾 2 GB ⚙️ X\n🇬🇧 / 🇵🇹", "", &["en", "pt"], &[], "dual"),
        ("Made Up Show [Multi-Sub][Legendado] 1080p WEB-DL\n👤 1 💾 2 GB ⚙️ X\nMulti Subs / 🇵🇹", "", &[], &["pt"], "unknown"),
        ("Made Up Show 2008 FRENCH 720p HDTV\n👤 1 💾 2 GB ⚙️ X\n🇫🇷", "", &["fr"], &[], "single"),
        // a sub word right after another bracket does not take the next bracket's tag
        ("Made Up Film [Multi Audio & Sub][Eng] 1080p\n👤 1 💾 2 GB ⚙️ X\nMulti Audio / 🇬🇧", "", &["en"], &[], "multi"),
        // subtitle wordings, both letter cases and both orders: a code beside the sub word is a subtitle language
        ("Made Up Show S01 1080p nl subs\n👤 1 💾 2 GB ⚙️ X\n🇳🇱", "", &[], &["nl"], "unknown"),
        ("Made Up Show S01 1080p NL Subs\n👤 1 💾 2 GB ⚙️ X\n🇳🇱", "", &[], &["nl"], "unknown"),
        ("Made Up Show S01 1080p NL-Subs\n👤 1 💾 2 GB ⚙️ X", "", &[], &["nl"], "unknown"),
        ("Made Up Show S01 1080p nl-subs\n👤 1 💾 2 GB ⚙️ X", "", &[], &["nl"], "unknown"),
        ("Made Up Show S01 1080p subs nl\n👤 1 💾 2 GB ⚙️ X\n🇳🇱", "", &[], &["nl"], "unknown"),
        ("Made Up Show S01 1080p SUBS NL\n👤 1 💾 2 GB ⚙️ X", "", &[], &["nl"], "unknown"),
        ("Made Up Show S01 1080p ENG.Sub\n👤 1 💾 2 GB ⚙️ X", "", &[], &["en"], "unknown"),
        ("Made Up Show S01 1080p eng.sub\n👤 1 💾 2 GB ⚙️ X", "", &[], &["en"], "unknown"),
        ("Made Up Show S01 1080p Eng Subs\n👤 1 💾 2 GB ⚙️ X", "", &[], &["en"], "unknown"),
        ("Made Up Show S01 1080p fr subs\n👤 1 💾 2 GB ⚙️ X", "", &[], &["fr"], "unknown"),
        ("Made Up Show S01 1080p French subbed\n👤 1 💾 2 GB ⚙️ X", "", &[], &["fr"], "unknown"),
        ("Made Up Show S01 1080p ENG+subs\n👤 1 💾 2 GB ⚙️ X", "", &["en"], &[], "single"),
        ("Made Up Show S01 1080p ENG +subs\n👤 1 💾 2 GB ⚙️ X", "", &["en"], &[], "single"),
        ("Made Up Show S01 1080p SUBFRENCH\n👤 1 💾 2 GB ⚙️ X", "", &[], &["fr"], "unknown"),
        ("Made Up Show S01 1080p SubFrench\n👤 1 💾 2 GB ⚙️ X", "", &[], &["fr"], "unknown"),
        ("Made Up Show S01 1080p vostfr\n👤 1 💾 2 GB ⚙️ X", "", &[], &["fr"], "unknown"),
        ("Made Up Show S01 1080p ESub\n👤 1 💾 2 GB ⚙️ X", "", &[], &["en"], "unknown"),
        ("Made Up Show S01 1080p esubs\n👤 1 💾 2 GB ⚙️ X", "", &[], &["en"], "unknown"),
        ("Made Up Show S01 1080p Multi-Subs\n👤 1 💾 2 GB ⚙️ X", "", &[], &[], "unknown"),
        ("Made Up Show S01 1080p Multi Sub\n👤 1 💾 2 GB ⚙️ X", "", &[], &[], "unknown"),
        ("Made Up Show S01 1080p multi sub\n👤 1 💾 2 GB ⚙️ X\n🇳🇱", "", &[], &["nl"], "unknown"),
        // audio then a lower-case subtitle code
        ("Made Up Show S01 1080p KOR nl subs\n👤 1 💾 2 GB ⚙️ X", "", &["ko"], &["nl"], "single"),
        // a code inside a longer word is neither spoken nor subtitle
        ("Made Up Show S01 1080p snl subs\n👤 1 💾 2 GB ⚙️ X", "", &[], &[], "unknown"),
        ("Made Up Show S01 1080p subsnl\n👤 1 💾 2 GB ⚙️ X", "", &[], &[], "unknown"),
        ("Made Up Show S01 1080p unsubs\n👤 1 💾 2 GB ⚙️ X", "", &[], &[], "unknown"),
        ("Made Up Show S01 1080p nlsubs\n👤 1 💾 2 GB ⚙️ X", "", &[], &["nl"], "unknown"),
        // common English words in lower case are not codes, even beside a sub word
        ("Made Up Show S01 1080p watch it subs\n👤 1 💾 2 GB ⚙️ X", "", &[], &[], "unknown"),
        // several languages
        ("Made Up Show S01 1080p subs nl fr de\n👤 1 💾 2 GB ⚙️ X", "", &[], &["de", "fr", "nl"], "unknown"),
        // several languages from a list of tags in the name
        ("Made Up Film 2021 Eng.Fre.Ger.Ita.Por.Spa.Pol.Hin.Jpn 1080p\n👤 1 💾 2 GB ⚙️ X\n🇬🇧 / 🇯🇵 / 🇮🇹 / 🇵🇹 / 🇪🇸 / 🇫🇷 / 🇩🇪 / 🇮🇳 / 🇵🇱", "", &["de", "en", "es", "fr", "hi", "it", "ja", "pl", "pt"], &[], "multi"),
        // capitals only for the two-letter tags
        ("Made Up Film (2001) FR [1080p] BluRay x244-GRP\n👤 1 💾 2 GB ⚙️ X\n🇫🇷", "", &["fr"], &[], "single"),
        ("Made Up Film (1994) 1080p BluRay X265 AAC 7.1 EN FR SP Joy\n👤 1 💾 2 GB ⚙️ X\n🇬🇧 / 🇫🇷", "", &["en", "fr"], &[], "dual"),
        ("What it is de la es el 1080p\n👤 1 💾 2 GB ⚙️ X", "", &[], &[], "unknown"),
        // a tag inside a longer word must not match
        ("Made Up Film 2021 Gerald99 1080p\n👤 1 💾 2 GB ⚙️ X", "", &[], &[], "unknown"),
        ("Made Up Film 2013 DVDSCR XViD AC3-FiNGERBLaST\n👤 1 💾 2 GB ⚙️ X", "", &[], &[], "unknown"),
        ("Made Up Film 2013 PROPER 720p AC3-AVeNGeRZ\n👤 1 💾 2 GB ⚙️ X", "", &[], &[], "unknown"),
        ("Made Up Film Marital Vitality ITALY Cheetah Engineers 1080p\n👤 1 💾 2 GB ⚙️ X", "", &[], &[], "unknown"),
        ("Made Up Film Rustic Russet Korea Spartan Portugal-Style Hinterland 1080p\n👤 1 💾 2 GB ⚙️ X", "", &[], &[], "unknown"),
        ("Made Up Film Dualshock Multiplex Substance Subway Dubious 1080p\n👤 1 💾 2 GB ⚙️ X", "", &[], &[], "unknown"),
        ("Made Up Film DUAL LAYER DVD9\n👤 1 💾 2 GB ⚙️ X", "", &[], &[], "unknown"),
        // tags in brackets and mixed case
        ("Made Up Film [iTA] [eNg] 1080p\n👤 1 💾 2 GB ⚙️ X", "", &["en", "it"], &[], "dual"),
        ("Made Up Film (ITA)(ENG) 1080p\n👤 1 💾 2 GB ⚙️ X", "", &["en", "it"], &[], "dual"),
        // the file's own name counts too
        ("Made Up Pack S01 1080p\n👤 1 💾 2 GB ⚙️ X", "made.up.s01e01.1080p.GER.mkv", &["de"], &[], "single"),
        // flags alone, flags with no stats line
        ("🇬🇧 / 🇫🇷", "", &["en", "fr"], &[], "dual"),
        ("", "", &[], &[], "unknown"),
        // an unknown flag is ignored
        ("Made Up Film 1080p\n👤 1 💾 2 GB ⚙️ X\n🇿🇿", "", &[], &[], "unknown"),
    ];

    #[test]
    fn language_marks_follow_the_cases() {
        let mut bad = Vec::new();
        for (title, file, langs, subs, audio) in CASES {
            let got = language_marks(title, file);
            let want = LanguageMarks {
                languages: langs.iter().map(|s| s.to_string()).collect(),
                sub_languages: subs.iter().map(|s| s.to_string()).collect(),
                audio,
            };
            if got != want {
                bad.push(format!("{title:?} + {file:?}\n   got  {got:?}\n   want {want:?}"));
            }
        }
        assert!(bad.is_empty(), "{} of {} cases differ:\n{}", bad.len(), CASES.len(), bad.join("\n"));
    }
}
