//! Finds the VB-Cable download link on VB-Audio's page.

pub const CABLE_PAGE: &str = "https://vb-audio.com/Cable/";
/// VB-Audio's second, separate virtual cable.
pub const HIFI_PACK: &str =
    "https://download.vb-audio.com/Download_CABLE/HiFiCableAsioBridgeSetup_v1007.zip";
pub const FALLBACK_PACK: &str =
    "https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack46.zip";

const PREFIX: &str = "https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack";

/// The highest-numbered Windows driver pack linked from the page.
pub fn latest_pack_url(html: &str) -> Option<String> {
    let mut best: Option<u32> = None;
    let mut rest = html;
    while let Some(at) = rest.find(PREFIX) {
        rest = &rest[at + PREFIX.len()..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if rest[digits.len()..].starts_with(".zip") {
            if let Ok(n) = digits.parse::<u32>() {
                best = Some(best.map_or(n, |b| b.max(n)));
            }
        }
    }
    best.map(|n| format!("{PREFIX}{n}.zip"))
}

/// Whether Windows' signature check passed and names VB-Audio's author.
/// `report` is "Status|Subject" as PowerShell's Get-AuthenticodeSignature
/// gives them.
pub fn signature_is_vb_audio(report: &str) -> bool {
    let Some((status, subject)) = report.split_once('|') else { return false };
    let subject = subject.to_uppercase();
    status.trim() == "Valid" && (subject.contains("BUREL") || subject.contains("VB-AUDIO"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_highest_pack() {
        let html = format!(
            r#"<a href="{PREFIX}43.zip">old</a> <a href="{PREFIX}46.zip">new</a>
               <a href="https://download.vb-audio.com/Download_MAC/VBCable_MACDriver_Pack108.zip">mac</a>"#
        );
        assert_eq!(latest_pack_url(&html), Some(format!("{PREFIX}46.zip")));
    }

    #[test]
    fn none_when_absent_or_malformed() {
        assert_eq!(latest_pack_url("<html></html>"), None);
        assert_eq!(latest_pack_url(&format!("{PREFIX}.zip {PREFIX}12.exe")), None);
    }

    #[test]
    fn signature_must_be_valid_and_from_vb_audio() {
        let subject = "CN=BUREL VINCENT Entrepreneur individuel, O=BUREL VINCENT Entrepreneur individuel, C=FR";
        assert!(signature_is_vb_audio(&format!("Valid|{subject}")));
        assert!(!signature_is_vb_audio(&format!("HashMismatch|{subject}")));
        assert!(!signature_is_vb_audio("Valid|CN=Somebody Else"));
        assert!(!signature_is_vb_audio("NotSigned|"));
        assert!(!signature_is_vb_audio(""));
    }

    #[test]
    fn fallback_is_a_pack_link() {
        assert_eq!(latest_pack_url(FALLBACK_PACK).as_deref(), Some(FALLBACK_PACK));
    }
}
