//! States of India and tax numbers (GSTIN).

use serde::{Deserialize, Serialize};

use crate::BillingError;

/// Codes that GST uses. Historic ones no longer exist: they are only on old
/// documents.
const STATES: &[(&str, &str, bool)] = &[
    ("01", "Jammu and Kashmir", true),
    ("02", "Himachal Pradesh", true),
    ("03", "Punjab", true),
    ("04", "Chandigarh", true),
    ("05", "Uttarakhand", true),
    ("06", "Haryana", true),
    ("07", "Delhi", true),
    ("08", "Rajasthan", true),
    ("09", "Uttar Pradesh", true),
    ("10", "Bihar", true),
    ("11", "Sikkim", true),
    ("12", "Arunachal Pradesh", true),
    ("13", "Nagaland", true),
    ("14", "Manipur", true),
    ("15", "Mizoram", true),
    ("16", "Tripura", true),
    ("17", "Meghalaya", true),
    ("18", "Assam", true),
    ("19", "West Bengal", true),
    ("20", "Jharkhand", true),
    ("21", "Odisha", true),
    ("22", "Chhattisgarh", true),
    ("23", "Madhya Pradesh", true),
    ("24", "Gujarat", true),
    ("25", "Daman and Diu", false), // part of 26
    ("26", "Dadra and Nagar Haveli and Daman and Diu", true),
    ("27", "Maharashtra", true),
    ("28", "Andhra Pradesh (before 2014)", false), // now 36 and 37
    ("29", "Karnataka", true),
    ("30", "Goa", true),
    ("31", "Lakshadweep", true),
    ("32", "Kerala", true),
    ("33", "Tamil Nadu", true),
    ("34", "Puducherry", true),
    ("35", "Andaman and Nicobar Islands", true),
    ("36", "Telangana", true),
    ("37", "Andhra Pradesh", true),
    ("38", "Ladakh", true),
    ("97", "Other Territory", true),
];

/// Also of a historic state.
pub fn state_name(code: &str) -> Option<&'static str> {
    STATES
        .iter()
        .find(|state| state.0 == code)
        .map(|state| state.1)
}

/// A state that an address can be in today.
pub fn is_selectable(code: &str) -> bool {
    STATES.iter().any(|state| state.0 == code && state.2)
}

/// Whether length, structure and check digit are right. Expects capital letters.
pub fn is_valid(gstin: &str) -> bool {
    let bytes = gstin.as_bytes();
    let shape = bytes.len() == 15
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            0 | 1 | 7..=10 => byte.is_ascii_digit(),
            2..=6 | 11 => byte.is_ascii_uppercase(),
            _ => byte.is_ascii_digit() || byte.is_ascii_uppercase(),
        });
    shape && bytes.get(..14).and_then(check_digit) == bytes.get(14).copied()
}

const DIGITS: &[u8; 36] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";

/// Luhn's method with 36 digits.
fn check_digit(digits: &[u8]) -> Option<u8> {
    let mut sum = 0;
    for (index, digit) in digits.iter().enumerate() {
        let value = DIGITS.iter().position(|known| known == digit)?;
        let product = value * (1 + index % 2);
        sum += product / 36 + product % 36;
    }
    DIGITS.get((36 - sum % 36) % 36).copied()
}

/// Name, address and tax number of a seller or a buyer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Party {
    pub legal_name: String,
    pub address: String,
    /// GST code of the state, for example `27`. Decides which tax applies.
    pub state_code: String,
    /// Only of those who are registered for GST.
    pub gstin: Option<String>,
}

const fn invalid(field: &'static str, message: &'static str) -> BillingError {
    BillingError::Invalid { field, message }
}

impl Party {
    /// Tidies up and checks what a person entered.
    pub fn validate(self) -> Result<Self, BillingError> {
        let legal_name = self.legal_name.trim().to_owned();
        if legal_name.is_empty()
            || legal_name.chars().count() > 200
            || legal_name.chars().any(char::is_control)
        {
            return Err(invalid(
                "legal_name",
                "Enter a name of up to 200 characters.",
            ));
        }
        let address = self.address.replace("\r\n", "\n").trim().to_owned();
        if address.is_empty()
            || address.chars().count() > 500
            || address.chars().any(|c| c.is_control() && c != '\n')
        {
            return Err(invalid(
                "address",
                "Enter an address of up to 500 characters.",
            ));
        }
        if !is_selectable(&self.state_code) {
            return Err(invalid(
                "state_code",
                "Enter the two-digit GST code of a state.",
            ));
        }
        let gstin = self
            .gstin
            .map(|gstin| gstin.trim().to_ascii_uppercase())
            .filter(|gstin| !gstin.is_empty());
        if let Some(gstin) = &gstin {
            if !is_valid(gstin) {
                return Err(invalid(
                    "gstin",
                    "This is not a valid GSTIN. Check it for typing mistakes.",
                ));
            }
            if !gstin.starts_with(&self.state_code) {
                return Err(invalid("gstin", "This GSTIN belongs to another state."));
            }
        }
        Ok(Self {
            legal_name,
            address,
            state_code: self.state_code,
            gstin,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = "27AAPFU0939F1ZV";

    #[test]
    fn accepts_only_the_right_check_digit() {
        assert!(is_valid(VALID));
        for digit in DIGITS {
            let changed = format!("{}{}", &VALID[..14], char::from(*digit));
            assert_eq!(is_valid(&changed), changed == VALID, "{changed}");
        }
    }

    #[test]
    fn notices_every_single_typing_mistake() {
        for index in 0..15 {
            for digit in DIGITS {
                let mut bytes = VALID.as_bytes().to_vec();
                bytes[index] = *digit;
                let changed = String::from_utf8(bytes).unwrap();
                assert_eq!(is_valid(&changed), changed == VALID, "{changed}");
            }
        }
        for bad in [
            "",
            "27AAPFU0939F1Z",
            "27AAPFU0939F1ZVV",
            "27aapfu0939f1zv",
            "27AAPFU0939F1Zé",
            "ééééééé1",
        ] {
            assert!(!is_valid(bad), "{bad}");
        }
    }

    #[test]
    fn knows_the_states() {
        assert_eq!(state_name("27"), Some("Maharashtra"));
        assert!(is_selectable("37") && is_selectable("38") && is_selectable("97"));
        for historic in ["25", "28"] {
            assert!(state_name(historic).is_some() && !is_selectable(historic));
        }
        for unknown in ["00", "39", "96", "99", "7", ""] {
            assert!(state_name(unknown).is_none(), "{unknown}");
        }
        assert_eq!(STATES.len(), 39);
        assert!(STATES.is_sorted_by(|a, b| a.0 < b.0));
    }

    fn party(state_code: &str, gstin: Option<&str>) -> Party {
        Party {
            legal_name: " Acme ".into(),
            address: " 1 Road\r\nMumbai ".into(),
            state_code: state_code.into(),
            gstin: gstin.map(Into::into),
        }
    }

    #[test]
    fn checks_a_party() {
        let good = party("27", Some(" 27aapfu0939f1zv ")).validate().unwrap();
        assert_eq!(good.legal_name, "Acme");
        assert_eq!(good.address, "1 Road\nMumbai");
        assert_eq!(good.gstin.as_deref(), Some(VALID));
        // An empty field of a form is no number.
        assert_eq!(party("27", Some(" ")).validate().unwrap().gstin, None);
        for bad in [
            party("29", Some(VALID)),
            party("28", None),
            party("", None),
            party("27", Some("27AAPFU0939F1ZX")),
            Party {
                legal_name: " ".into(),
                ..party("27", None)
            },
            Party {
                address: "a\0b".into(),
                ..party("27", None)
            },
            Party {
                address: "ä".repeat(501),
                ..party("27", None)
            },
        ] {
            assert!(bad.clone().validate().is_err(), "{bad:?}");
        }
    }
}
