//! UPI narrations as payee suggestions.
//!
//! Banks do not standardise the narration, so this reads the stable tokens
//! instead: the twelve-digit UTR, the VPA, the P2x marker and the direction.
//! It proposes only a readable counterparty. A phone number, a masked VPA, a
//! bank name, a payment service or a transaction note is never a payee.

use super::{brands, normalize_payee_name};

/// A payee this module proposes, before it is wrapped in [`SuggestedPayee`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpiPayee {
    pub name: String,
    pub key: String,
}

/// Merchant prefixes that name a payee even when the VPA hides the merchant.
const BRANDS: &[(&str, &str)] = &[
    ("paytmqr", "Paytm"),
    ("paytm-", "Paytm"),
    ("blinkit", "Blinkit"),
    ("zepto", "Zepto"),
    ("zomato", "Zomato"),
    ("swiggy", "Swiggy"),
    ("irctc", "IRCTC"),
    ("amazon", "Amazon"),
    ("bharatpe", "BharatPe"),
    ("thesmartq", "SmartQ"),
    ("smartq", "SmartQ"),
    ("hungerbox", "HungerBox"),
    ("mygate", "MyGate"),
    ("airtel", "Airtel"),
    ("dmrc", "DMRC"),
    ("playstore", "Google Play"),
    ("bhimcashback", "BHIM Cashback"),
    ("netflix", "Netflix"),
    ("bigbasket", "BigBasket"),
    ("jio", "Jio"),
    ("hotstar", "Hotstar"),
];

const MARKERS: &[&str] = &[
    "P2A", "P2M", "P2PM", "P2V", "P2P", "M2P", "B2C", "M2M", "B2B",
];
const DIRECTIONS: &[&str] = &["CR", "DR", "IN", "OUT"];

/// Words that say what the movement was, not who was paid.
const NOISE: &[&str] = &[
    "upi",
    "upi payment",
    "payment",
    "payments",
    "pay to",
    "sent using",
    "collect",
    "collect request",
    "mandate",
    "mandate execution",
    "mandateexecute",
    "autopay",
    "refund",
    "reversal",
    "na",
    "n/a",
    "self",
    "frame",
    "account",
    "transfer",
    "fund transfer",
    "test",
    "gift",
    "booking",
    "rent",
    "food",
    "shopping",
    "salary",
    "interest",
    "cashback",
    "reimbursement",
    "bill",
    "recharge",
    "subscription",
    "deposit",
    "withdrawal",
    "upiintent",
    "upi payment-tes",
];

/// Banks and payment services whose names are not a counterparty.
const BANKS_PSPS: &[&str] = &[
    "icici",
    "hdfc",
    "sbi",
    "state bank",
    "axis",
    "pnb",
    "punjab national",
    "punjab nationa",
    "boi",
    "bank of india",
    "kotak",
    "yes bank",
    "indusind",
    "canara",
    "citi",
    "citibank",
    "rbl",
    "bandhan",
    "idbi",
    "ubi",
    "union bank",
    "federal",
    "idfc",
    "au bank",
    "au small",
    "dbs",
    "hsbc",
    "baroda",
    "bob",
    "googlepay",
    "google pay",
    "phonepe",
    "paytm",
    "bhim",
    "gpay",
    "amazon pay",
    "mobikwik",
    "freecharge",
    "razorpay",
    "payu",
    "billdesk",
    "npci",
    "clearing",
    "indian clearing",
    "airtel payments",
    "fiserv",
    "goog payme",
    "googpay",
    "utib",
    "yesb",
    "icic",
    "sbin",
    "punb",
    "kkbk",
    "aubl",
];

const ACRONYMS: &[&str] = &[
    "irctc", "mtnl", "sbi", "hdfc", "icici", "pnb", "boi", "upi", "npci", "bhim", "lic", "epfo",
    "ppf", "neft", "imps", "rtgs", "utr", "gst", "tds",
];

/// Whether this text has the shape of a UPI narration rather than a card or
/// transfer line that merely mentions UPI.
pub fn is_upi_text(text: &str) -> bool {
    let text = text.trim_start().to_uppercase();
    text.starts_with("UPI/")
        || text.starts_with("UPI-")
        || text.starts_with("UPI REM")
        || text.starts_with("UPIRET")
        || text.starts_with("BUPI/")
        || text.starts_with("VPI-")
        || text.contains(" UPI-")
        || text.contains("TRANSFER-UPI/")
}

/// The payee a UPI narration names, or None when it names none.
pub fn suggested_payee(text: &str) -> Option<UpiPayee> {
    let text = text.replace(['\r', '\n'], "");
    let text = text.trim().trim_end_matches('-').trim();
    if !is_upi_text(text) {
        return None;
    }

    // HDFC exports that put the UTR first: `<RRN> UPI-NAME-VPA-...`.
    if let Some(at) = text.find(" UPI-") {
        let lead = text[..at].trim();
        if lead.len() == 12 && lead.bytes().all(|b| b.is_ascii_digit()) {
            let rest = &text[at + 5..];
            if let Some(name) = rest.split('-').next() {
                let name = name_from_token(name).or_else(|| {
                    let name = name.trim();
                    (!is_noise(name)).then(|| title_case(name))
                });
                if let Some(name) = name {
                    return Some(payee(&name));
                }
            }
        }
    }

    let tokens: Vec<&str> = text
        .split('/')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.len() < 2 {
        return None;
    }

    let marker = tokens.iter().position(|token| is_marker(token));
    let utr = tokens.iter().position(|token| is_utr(token));
    let vpa = tokens.iter().position(|token| token.contains('@'));

    // A brand in any segment is the strongest name, but never a bank or PSP.
    for token in &tokens {
        if let Some(brand) = brand_of(token) {
            return Some(payee(brand));
        }
    }
    if let Some(at) = vpa {
        if let Some(brand) = brand_of(tokens[at].split('@').next().unwrap_or_default()) {
            return Some(payee(brand));
        }
    }

    // The name after a P2x/CR/DR marker, skipping the UTR and the VPA.
    let mut candidates: Vec<&str> = Vec::new();
    if let Some(at) = marker {
        candidates.extend(tokens.iter().skip(at + 1));
    }
    if let Some(at) = vpa {
        if let Some(before) = at.checked_sub(1).and_then(|i| tokens.get(i)) {
            candidates.push(before);
        }
    }
    if let Some(at) = utr {
        candidates.extend(tokens.iter().skip(at + 1));
    }
    candidates.extend(tokens.iter());

    for token in candidates {
        if let Some(name) = name_from_token(token) {
            return Some(payee(&name));
        }
    }
    None
}

fn payee(name: &str) -> UpiPayee {
    UpiPayee {
        name: name.to_string(),
        key: normalize_payee_name(name),
    }
}

fn is_marker(token: &str) -> bool {
    MARKERS.contains(&token.to_uppercase().as_str())
}

fn is_direction(token: &str) -> bool {
    DIRECTIONS.contains(&token.to_uppercase().as_str())
}

fn is_utr(token: &str) -> bool {
    token.len() == 12 && token.bytes().all(|b| b.is_ascii_digit())
}

fn is_phone(token: &str) -> bool {
    let digits: String = token
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    digits.len() == 10
        && digits.as_bytes()[0].is_ascii_digit()
        && (b'6'..=b'9').contains(&digits.as_bytes()[0])
        && digits.bytes().all(|b| b.is_ascii_digit())
}

fn is_masked(token: &str) -> bool {
    let compact: String = token
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '*')
        .collect::<String>()
        .to_lowercase();
    compact.starts_with("xx") || compact.starts_with("**") || compact.contains("xxxx")
}

fn is_noise(token: &str) -> bool {
    let text = token
        .to_lowercase()
        .replace(|c: char| !c.is_ascii_alphanumeric(), " ");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty()
        || text.starts_with("upi ")
        || NOISE.contains(&text.as_str())
        || is_direction(token)
        || is_marker(token)
        || is_utr(token)
        || is_phone(token)
        || is_masked(token)
    {
        return true;
    }
    BANKS_PSPS.iter().any(|word| {
        text == *word
            || text.starts_with(&format!("{word} "))
            || text.ends_with(&format!(" {word}"))
    })
}

fn brand_of(token: &str) -> Option<&'static str> {
    let text = token
        .split('@')
        .next()
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    if text.is_empty() {
        return None;
    }
    if let Some(brand) = brands::match_name(&text) {
        return Some(brand.name.as_str());
    }
    BRANDS
        .iter()
        .find(|(prefix, _)| text.starts_with(prefix))
        .map(|(_, name)| *name)
}

/// A readable name from one segment, or None when it is a note, an ID or an
/// opaque handle.
fn name_from_token(token: &str) -> Option<String> {
    let token = token.trim();
    if token.is_empty() || is_noise(token) {
        return None;
    }
    if let Some(local) = token.split('@').next().filter(|_| token.contains('@')) {
        return human_name(local);
    }
    if token
        .chars()
        .all(|c| c.is_ascii_digit() || !c.is_ascii_alphanumeric())
    {
        return None;
    }
    if token.chars().filter(|c| c.is_alphabetic()).count() < 3 {
        return None;
    }
    human_name(token)
}

fn human_name(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() || is_phone(value) || is_masked(value) {
        return None;
    }
    let has_separator = value.contains(['.', '_', '-', ' ']);
    let mut parts: Vec<String> = value
        .split(['.', '_', '-', ' '])
        .map(|part| part.trim_end_matches(|c: char| c.is_ascii_digit()).trim())
        .filter(|part| part.chars().any(|c| c.is_alphabetic()))
        .filter(|part| part.len() >= if has_separator { 1 } else { 2 })
        .map(|part| part.to_string())
        .collect();
    if parts.is_empty() {
        return None;
    }
    if parts.len() == 1 && !value.ends_with(|c: char| c.is_ascii_digit()) {
        // A single word without a trailing number is a username, not a name.
        return None;
    }
    if parts.len() == 1 && parts[0].len() < 3 {
        return None;
    }
    parts = parts.into_iter().map(|part| title_case(&part)).collect();
    let name = parts.join(" ");
    (name.chars().count() >= 4).then_some(name)
}

fn title_case(value: &str) -> String {
    value
        .split_whitespace()
        .filter(|word| !word.is_empty())
        .map(|word| {
            let lower = word.to_lowercase();
            if ACRONYMS.contains(&lower.as_str()) {
                lower.to_uppercase()
            } else {
                let mut chars = lower.chars();
                chars
                    .next()
                    .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
                    .unwrap_or_default()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(text: &str) -> Option<String> {
        suggested_payee(text).map(|payee| payee.name)
    }

    #[test]
    fn reads_the_name_around_the_stable_tokens() {
        for (text, expected) in [
            (
                "UPI/P2A/412345678901/SUJOY MUK/HDFC BANK/Rent",
                Some("Sujoy Muk"),
            ),
            (
                "UPI/412345678901/UPI Payment/rahul.k@okaxis/ICICI Bank/ICI1",
                Some("Rahul K"),
            ),
            (
                "UPI/412345678901/UPI Payment/tuhina.mukherje//ICI2",
                Some("Tuhina Mukherje"),
            ),
            (
                "UPI/ZOMATO/zomato@paytm/Food/YES BANK/412345678901/ICI3",
                Some("Zomato"),
            ),
            (
                "UPI/412345678901/P2V/rahul.k@okaxis/RAHUL K",
                Some("Rahul K"),
            ),
            ("UPI/412345678901/1701201012/RAHUL K/ICIC", Some("Rahul K")),
            (
                "BY TRANSFER-UPI/CR/412345678901/RAHUL K/YESB/rahul.k@ybl/NA--",
                Some("Rahul K"),
            ),
            (
                "UPI/CR/412345678901/RAHUL K/HDFC/rahul.k@hdfcbank/Pension",
                Some("Rahul K"),
            ),
            (
                "UPI/RAHUL KUMAR SH/412345678901/Fund Transfer",
                Some("Rahul Kumar Sh"),
            ),
        ] {
            assert_eq!(name(text).as_deref(), expected, "{text}");
        }
    }

    #[test]
    fn reads_a_name_beside_a_phone_vpa() {
        assert_eq!(
            name("UPI/412345678901/Naveen Navratri/9871330773@ybl/ICICI Bank/ICI1").as_deref(),
            Some("Naveen Navratri")
        );
        assert_eq!(
            name("UPI/9876543210@ybl/RAHUL K/YES BANK").as_deref(),
            Some("Rahul K")
        );
    }

    #[test]
    fn reads_the_hdfc_leading_utr_form() {
        assert_eq!(
            name("212875972061 UPI-sujoy mukherjee-sohamm@dbs-N TXN TIME 10:35:01").as_deref(),
            Some("Sujoy Mukherjee")
        );
        assert_eq!(
            name("221549002930 UPI-JITENDER DAWAR-jitenderdawa TXN TIME 08:28:01").as_deref(),
            Some("Jitender Dawar")
        );
        assert_eq!(
            name("216014801067 UPI-Zerodha-zerodhabroking@axisb TXN TIME 09:45:04").as_deref(),
            Some("Zerodha")
        );
    }

    #[test]
    fn refuses_phones_masks_and_noise() {
        for text in [
            "UPI/412345678901/UPI Payment-Tes/9999022990@pnb/",
            "UPI/412345678901/UPI/sr7502468@okaxi/Canara Bank/ICI1",
            "UPI/412345678901/Test/9810633828@sbi/State Bank Of I/SBI1",
            "UPI/412345678901/UPI/9999054035@ptyes/ICICI Bank/ICI1",
            "UPI/412345678901/UPI/GOOGLEPAY/UTIB/goog-payme/UPI--",
            "UPI REM 20230120-302083474217 TXN TIME 20:36:46",
            "UPIRET-20240507-412848497004 TXN TIME 01:28:18",
            "BUPI/030314098297/29-10-2020 14:29:04/UPI",
            "VPI-10139621 CC BILL MAR 2013",
        ] {
            assert_eq!(name(text), None, "{text}");
        }
    }

    #[test]
    fn maps_known_merchants() {
        assert_eq!(
            name("UPI/412345678901/UPI/paytmqr12345/Paytm Payments/ICI1").as_deref(),
            Some("Paytm")
        );
        assert_eq!(
            name("UPI/Thesmartq1/XXpayu@mairtel/UPIIntent/AIRTEL").as_deref(),
            Some("SmartQ")
        );
        assert_eq!(
            name("UPI/Blinkit/paytm-blinkit@/Blinkit Pa/YES BANK L/412345678901/ICI1").as_deref(),
            Some("Blinkit")
        );
    }

    #[test]
    fn key_is_the_normalized_name() {
        let payee =
            suggested_payee("UPI/P2A/412345678901/SUJOY MUK/HDFC BANK/Rent").expect("a name");
        assert_eq!(payee.key, "sujoy muk");
    }
}
