//! Official Feishu built-in emoticons (`:EmojiKey:`) for Card 2.0 Markdown.

/// Official 185-entry Feishu `emoji_type` catalogue supported in Card Markdown and Reactions.
pub const FEISHU_EMOJIS: &[&str] = &[
    "OK",
    "THUMBSUP",
    "THANKS",
    "MUSCLE",
    "FINGERHEART",
    "APPLAUSE",
    "FISTBUMP",
    "JIAYI",
    "DONE",
    "SMILE",
    "BLUSH",
    "LAUGH",
    "SMIRK",
    "LOL",
    "FACEPALM",
    "LOVE",
    "WINK",
    "PROUD",
    "WITTY",
    "SMART",
    "SCOWL",
    "THINKING",
    "SOB",
    "CRY",
    "ERROR",
    "NOSEPICK",
    "HAUGHTY",
    "SLAP",
    "SPITBLOOD",
    "TOASTED",
    "GLANCE",
    "DULL",
    "INNOCENTSMILE",
    "JOYFUL",
    "WOW",
    "TRICK",
    "YEAH",
    "ENOUGH",
    "TEARS",
    "EMBARRASSED",
    "KISS",
    "SMOOCH",
    "DROOL",
    "OBSESSED",
    "MONEY",
    "TEASE",
    "SHOWOFF",
    "COMFORT",
    "CLAP",
    "PRAISE",
    "STRIVE",
    "XBLUSH",
    "SILENT",
    "WAVE",
    "WHAT",
    "FROWN",
    "SHY",
    "DIZZY",
    "LOOKDOWN",
    "CHUCKLE",
    "WAIL",
    "CRAZY",
    "WHIMPER",
    "HUG",
    "BLUBBER",
    "WRONGED",
    "HUSKY",
    "SHHH",
    "SMUG",
    "ANGRY",
    "HAMMER",
    "SHOCKED",
    "TERROR",
    "PETRIFIED",
    "SKULL",
    "SWEAT",
    "SPEECHLESS",
    "SLEEP",
    "DROWSY",
    "YAWN",
    "SICK",
    "PUKE",
    "BETRAYED",
    "HEADSET",
    "EatingFood",
    "MeMeMe",
    "Sigh",
    "Typing",
    "Lemon",
    "Get",
    "LGTM",
    "OnIt",
    "OneSecond",
    "VRHeadset",
    "YouAreTheBest",
    "SALUTE",
    "SHAKE",
    "HIGHFIVE",
    "UPPERLEFT",
    "ThumbsDown",
    "SLIGHT",
    "TONGUE",
    "EYESCLOSED",
    "RoarForYou",
    "CALF",
    "BEAR",
    "BULL",
    "RAINBOWPUKE",
    "ROSE",
    "HEART",
    "PARTY",
    "LIPS",
    "BEER",
    "CAKE",
    "GIFT",
    "CUCUMBER",
    "Drumstick",
    "Pepper",
    "CANDIEDHAWS",
    "BubbleTea",
    "Coffee",
    "Yes",
    "No",
    "OKR",
    "CheckMark",
    "CrossMark",
    "MinusOne",
    "Hundred",
    "AWESOMEN",
    "Pin",
    "Alarm",
    "Loudspeaker",
    "Trophy",
    "Fire",
    "BOMB",
    "Music",
    "XmasTree",
    "Snowman",
    "XmasHat",
    "FIREWORKS",
    "2022",
    "REDPACKET",
    "FORTUNE",
    "LUCK",
    "FIRECRACKER",
    "StickyRiceBalls",
    "HEARTBROKEN",
    "POOP",
    "StatusFlashOfInspiration",
    "18X",
    "CLEAVER",
    "Soccer",
    "Basketball",
    "GeneralDoNotDisturb",
    "Status_PrivateMessage",
    "GeneralInMeetingBusy",
    "StatusReading",
    "StatusInFlight",
    "GeneralBusinessTrip",
    "GeneralWorkFromHome",
    "StatusEnjoyLife",
    "GeneralTravellingCar",
    "StatusBus",
    "GeneralSun",
    "GeneralMoonRest",
    "MoonRabbit",
    "Mooncake",
    "JubilantRabbit",
    "TV",
    "Movie",
    "Pumpkin",
    "BeamingFace",
    "Delighted",
    "ColdSweat",
    "FullMoonFace",
    "Partying",
    "GoGoGo",
    "ThanksFace",
    "SaluteFace",
    "Shrug",
    "ClownFace",
    "HappyDragon",
];

/// Resolve a case-insensitive or underscore-separated key to its official Feishu `emoji_type`.
pub fn canonical_feishu_emoticon(name: &str) -> Option<&'static str> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(&exact) = FEISHU_EMOJIS
        .iter()
        .find(|&&item| item.eq_ignore_ascii_case(trimmed))
    {
        return Some(exact);
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "check_mark" | "check" => Some("CheckMark"),
        "cross_mark" | "cross" => Some("CrossMark"),
        "thumbs_up" => Some("THUMBSUP"),
        "thumbs_down" => Some("ThumbsDown"),
        "on_it" => Some("OnIt"),
        "one_second" => Some("OneSecond"),
        "finger_heart" => Some("FINGERHEART"),
        "fist_bump" => Some("FISTBUMP"),
        _ => None,
    }
}

/// Normalize Feishu `:EmojiKey:` tokens in Card Markdown outside code spans and fenced blocks.
pub fn normalize_feishu_markdown_emoticons(input: &str) -> String {
    if !input.contains(':') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut in_fence = false;
    let lines: Vec<&str> = input.split('\n').collect();

    for (idx, line) in lines.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            out.push_str(line);
            continue;
        }
        if in_fence {
            out.push_str(line);
        } else {
            normalize_line_outside_inline_code(line, &mut out);
        }
    }
    out
}

fn normalize_line_outside_inline_code(line: &str, out: &mut String) {
    let mut rest = line;
    while !rest.is_empty() {
        if let Some(tick_pos) = rest.find('`') {
            normalize_plain_segment(&rest[..tick_pos], out);
            let after_open = &rest[tick_pos + 1..];
            if let Some(close_pos) = after_open.find('`') {
                out.push_str(&rest[tick_pos..=tick_pos + 1 + close_pos]);
                rest = &after_open[close_pos + 1..];
            } else {
                out.push_str(&rest[tick_pos..]);
                break;
            }
        } else {
            normalize_plain_segment(rest, out);
            break;
        }
    }
}

fn normalize_plain_segment(seg: &str, out: &mut String) {
    let bytes = seg.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b':' {
            let prev_ok = i == 0 || (!bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'/');
            if prev_ok
                && let Some(rel_end) = seg[i + 1..].find(':')
                && rel_end > 0
                && rel_end <= 32
            {
                let token = &seg[i + 1..i + 1 + rel_end];
                let end_idx = i + 1 + rel_end + 1;
                let next_ok = end_idx == bytes.len()
                    || (!bytes[end_idx].is_ascii_alphanumeric() && bytes[end_idx] != b'/');
                if next_ok
                    && token
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    && let Some(canon) = canonical_feishu_emoticon(token)
                {
                    out.push(':');
                    out.push_str(canon);
                    out.push(':');
                    i = end_idx;
                    continue;
                }
            }
        }
        let ch = seg[i..].chars().next().unwrap_or(':');
        out.push(ch);
        i += ch.len_utf8();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_feishu_emoticons_outside_code_only() {
        let src = "Status :done: & :on_it: in `:thinking:` URL https://example.com:8080/x\n```rust\nlet x = \":done:\";\n```\nNext :thumbs_up:";
        let normalized = normalize_feishu_markdown_emoticons(src);
        assert_eq!(
            normalized,
            "Status :DONE: & :OnIt: in `:thinking:` URL https://example.com:8080/x\n```rust\nlet x = \":done:\";\n```\nNext :THUMBSUP:"
        );
    }
}
