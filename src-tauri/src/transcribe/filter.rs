//! Post-processing: strips Whisper's well-known hallucinations on silence/noise
//! ("Продолжение следует…", "Thanks for watching", subtitle credits, [Music], …).

/// Phrases that Whisper produces out of thin air. Compared after normalisation
/// (lower-case, letters/digits only), as whole segments.
const HALLUCINATIONS: &[&str] = &[
    // Russian
    "продолжение следует",
    "спасибо за просмотр",
    "спасибо за внимание",
    "спасибо что смотрите",
    "подписывайтесь на канал",
    "ставьте лайки и подписывайтесь на канал",
    "до новых встреч",
    "до встречи",
    "субтитры сделал dimatorzok",
    "субтитры создавал dimatorzok",
    "субтитры подогнал симон",
    "редактор субтитров асинецкая корректор аегорова",
    "редактор субтитров а синецкая корректор а егорова",
    "корректор аегорова",
    "аплодисменты",
    "музыка",
    "смех",
    "динамичная музыка",
    "спокойная музыка",
    "веселая музыка",
    "весёлая музыка",
    "тревожная музыка",
    "титры",
    // English
    "thanks for watching",
    "thank you for watching",
    "thanks for watching and see you next time",
    "please subscribe",
    "like and subscribe",
    "subscribe to my channel",
    "see you next time",
    "see you in the next video",
    "thank you",
    "thank you so much",
    "bye",
    "you",
    "music",
    "applause",
    "silence",
    "blank_audio",
    "subtitles by the amaraorg community",
    "transcription by castingwords",
];

/// Phrases that are fine inside longer speech but are hallucinations when they are
/// the *only* thing recognised.
const ONLY_IF_ALONE: &[&str] = &["thank you", "thank you so much", "bye", "you", "до встречи"];

fn normalise(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last_space = true;
    for c in s.chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() || c == '_' {
            out.push(if c == 'ё' { 'е' } else { c });
            last_space = false;
        } else if !last_space {
            out.push(' ');
            last_space = true;
        }
    }
    out.trim().to_string()
}

fn is_hallucination(segment: &str, alone: bool) -> bool {
    let n = normalise(segment);
    if n.is_empty() {
        return true;
    }
    HALLUCINATIONS.iter().any(|h| {
        let h = normalise(h);
        n == h && (alone || !ONLY_IF_ALONE.contains(&h.as_str()))
    })
}

/// Removes bracketed annotations like `[Music]`, `(музыка)`, `*applause*`.
fn strip_annotations(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0i32;
    let mut in_star = false;
    for c in s.chars() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' if depth > 0 => depth -= 1,
            '*' => in_star = !in_star,
            '♪' | '♫' => {}
            _ if depth == 0 && !in_star => out.push(c),
            _ => {}
        }
    }
    out
}

/// Splits into sentences, keeping the terminal punctuation with each one.
fn sentences(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        cur.push(c);
        if matches!(c, '.' | '!' | '?' | '…') {
            // keep "..." / "?!" together
            while let Some(&n) = chars.peek() {
                if matches!(n, '.' | '!' | '?' | '…') {
                    cur.push(n);
                    chars.next();
                } else {
                    break;
                }
            }
            if chars.peek().is_none_or(|n| n.is_whitespace()) {
                out.push(std::mem::take(&mut cur));
            }
        }
    }
    out.push(cur);
    out.into_iter().map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
}

/// Cleans a list of segment texts into the final string to insert. Works per
/// sentence, so it also handles engines that return one blob of text (the API).
pub fn clean_segments<S: AsRef<str>>(segments: &[S]) -> String {
    let parts: Vec<String> = segments
        .iter()
        .flat_map(|s| sentences(&strip_annotations(s.as_ref())))
        .collect();
    let alone = parts.len() == 1;
    let kept: Vec<&str> = parts
        .iter()
        .filter(|p| !is_hallucination(p, alone))
        .map(String::as_str)
        .collect();
    tidy(&kept.join(" "))
}

/// Collapses whitespace and trims leading/trailing junk.
pub fn tidy(s: &str) -> String {
    let collapsed = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let t = collapsed.trim_matches(|c: char| c == '-' || c == '–' || c == '—' || c.is_whitespace());
    // Whisper sometimes emits a trailing "..." on cut-off speech; keep single dots.
    t.trim_end_matches("...").trim_end_matches('…').trim().to_string()
}

/// Heuristic for decoder artefacts: the same phrase repeated at the end, or far
/// more text than anyone can say in `secs` seconds.
pub fn looks_degenerate(text: &str, secs: f32) -> bool {
    let chars = text.chars().count() as f32;
    if chars > 8.0 && chars / secs.max(0.5) > 32.0 {
        return true;
    }
    let words: Vec<String> = normalise(text).split(' ').filter(|w| !w.is_empty()).map(str::to_string).collect();
    let n = words.len();
    // Same phrase twice in a row ("Thanks a lot. Thanks a lot.")
    if (3..=n / 2).any(|k| words[n - k..] == words[n - 2 * k..n - k]) {
        return true;
    }
    // The closing 4–8 words already appeared earlier (decoder looped back).
    (4..=8.min(n / 2)).any(|k| {
        let tail = &words[n - k..];
        words[..n - k].windows(k).any(|w| w == tail)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_known_hallucinations() {
        assert_eq!(clean_segments(&["Продолжение следует..."]), "");
        assert_eq!(clean_segments(&[" Thanks for watching!"]), "");
        assert_eq!(clean_segments(&["[Music]"]), "");
        assert_eq!(clean_segments(&["Субтитры сделал DimaTorzok"]), "");
        assert_eq!(clean_segments(&[" you"]), "");
    }

    #[test]
    fn detects_repeated_tail() {
        assert!(looks_degenerate("Hey, send the report by Friday? Thanks a lot. Thanks a lot.", 4.4));
        assert!(looks_degenerate(
            "А потом обсудим новый дизайн на созвоне в Zoom. Заметки, а потом обсудим новый дизайн на созвоне в Zoom.",
            9.7
        ));
        assert!(!looks_degenerate("Hey, can you send me the quarterly report by Friday? Thanks a lot.", 4.4));
        assert!(looks_degenerate(&"очень длинный текст ".repeat(20), 2.0));
    }

    #[test]
    fn keeps_real_speech() {
        assert_eq!(
            clean_segments(&[" Привет, отправь мне pull request.", " Thank you."]),
            "Привет, отправь мне pull request. Thank you."
        );
        assert_eq!(clean_segments(&[" Hello (laughs) world"]), "Hello world");
        assert_eq!(
            clean_segments(&["Купи молоко.", "Продолжение следует..."]),
            "Купи молоко."
        );
        // One blob from the API
        assert_eq!(
            clean_segments(&[" Привет из мока. Продолжение следует..."]),
            "Привет из мока."
        );
        assert_eq!(clean_segments(&["Версия 2.5 готова? Да!"]), "Версия 2.5 готова? Да!");
    }
}
