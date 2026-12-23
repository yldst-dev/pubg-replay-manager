use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderTokens {
    pub folder_name: String,
    pub match_id: String,
    pub category: String,
    pub season_build: String,
    pub platform_tag: String,
    pub mode_token: String,
    pub region_token: String,
    pub user_hash: Option<String>,
    pub is_arcade_or_custom: bool,
}

/// Parses a PUBG replay directory name such as:
/// `match.bro.official.pc-2018-44.steam.duo.as.2026.12.21.18.0256e2ea-...__USER__40841220...`
pub fn parse_folder_name(folder_name: &str) -> FolderTokens {
    let (base, user_hash) = match folder_name.split_once("__USER__") {
        Some((prefix, hash)) => (prefix, Some(hash.to_string())),
        None => (folder_name, None),
    };

    let parts: Vec<&str> = base.split('.').collect();
    if parts.len() >= 8 && parts[0] == "match" && parts[1] == "bro" {
        let category = parts[2].to_string();
        let season_build = parts[3].to_string();
        let platform_tag = normalize_platform(parts[4]);
        let mode_token = parts[5].to_string();
        let region_token = parts[6].to_string();
        let lower_cat = category.to_ascii_lowercase();
        let lower_mode = mode_token.to_ascii_lowercase();
        let is_arcade_or_custom = lower_cat.contains("arcade")
            || lower_cat.contains("custom")
            || lower_cat.contains("training")
            || lower_mode.contains("tdm")
            || lower_mode.contains("ibr")
            || lower_mode.contains("training");

        return FolderTokens {
            folder_name: folder_name.to_string(),
            match_id: folder_name.to_string(),
            category,
            season_build,
            platform_tag,
            mode_token,
            region_token,
            user_hash,
            is_arcade_or_custom,
        };
    }

    let lower = folder_name.to_ascii_lowercase();
    let platform_tag = if lower.contains("kakao") {
        "kakao".to_string()
    } else if lower.contains("steam") {
        "steam".to_string()
    } else {
        "unknown".to_string()
    };

    FolderTokens {
        folder_name: folder_name.to_string(),
        match_id: folder_name.to_string(),
        category: "unknown".to_string(),
        season_build: String::new(),
        platform_tag,
        mode_token: String::new(),
        region_token: String::new(),
        user_hash,
        is_arcade_or_custom: lower.contains("arcade") || lower.contains("tdm"),
    }
}

fn normalize_platform(raw: &str) -> String {
    match raw.to_ascii_lowercase().as_str() {
        "steam" => "steam".to_string(),
        "kakao" => "kakao".to_string(),
        "epic" => "epic".to_string(),
        other if !other.is_empty() => other.to_string(),
        _ => "unknown".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_steam_match_folder() {
        let name = "match.bro.official.pc-2018-44.steam.duo.as.2026.12.21.18.0256e2ea-5dd4-41c4-9fdf-08a716beaa2d__USER__408412201c148629b9c9d447e1d84e3e";
        let t = parse_folder_name(name);
        assert_eq!(t.category, "official");
        assert_eq!(t.season_build, "pc-2018-44");
        assert_eq!(t.platform_tag, "steam");
        assert_eq!(t.mode_token, "duo");
        assert_eq!(t.region_token, "as");
        assert_eq!(
            t.user_hash.as_deref(),
            Some("408412201c148629b9c9d447e1d84e3e")
        );
        assert!(!t.is_arcade_or_custom);
    }

    #[test]
    fn identifies_kakao_and_arcade() {
        let name = "match.bro.arcade.pc-2018-44.kakao.tdm.krjp.2026.12.21.18.abc__USER__999";
        let t = parse_folder_name(name);
        assert_eq!(t.platform_tag, "kakao");
        assert!(t.is_arcade_or_custom);
    }
}
