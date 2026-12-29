//! Where the list of countries is: `RM__COUNTRIES__DIRECTORY`, for the API and the monitoring
//! worker. It comes with the image, so nobody has to set this.

use std::path::PathBuf;

use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct CountrySettings {
    pub directory: PathBuf,
}

impl Default for CountrySettings {
    fn default() -> Self {
        Self {
            directory: "/usr/local/share/resellermail/countries".into(),
        }
    }
}
