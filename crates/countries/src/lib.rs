//! In which country an internet address is. The list is that of DB-IP, comes with the image of
//! the platform, and is read once into memory: no address ever leaves this machine for it.
//!
//! A reader of our own, because the two files are plain sorted text and a search in them is
//! short. Whatever is wrong with the list, sign-ins go on: there are just no countries then.

mod names;

use std::{
    fmt,
    fs::File,
    io::{self, BufRead, BufReader, Read},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    path::Path,
    sync::Arc,
};

use ipnetwork::IpNetwork;
use serde::Serialize;
use time::{Date, format_description::well_known::Iso8601};
use utoipa::ToSchema;

pub use names::name;

/// The licence of the list (CC BY 4.0) asks for this, as a link, wherever a country is shown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct CountrySource {
    #[schema(value_type = String, example = "IP Geolocation by DB-IP")]
    pub text: &'static str,
    #[schema(value_type = String, example = "https://db-ip.com")]
    pub url: &'static str,
    /// The day of the list.
    #[schema(value_type = String, format = Date)]
    pub date: String,
}

const TEXT: &str = "IP Geolocation by DB-IP";
const URL: &str = "https://db-ip.com";

/// No line of a real list is nearly as long, so a file of something else ends early.
const LONGEST_LINE: u64 = 200;
const NOBODY: u8 = 0;

#[derive(Debug, thiserror::Error)]
pub enum ListError {
    #[error("{file}: {error}")]
    Read {
        file: &'static str,
        error: io::Error,
    },
    #[error("{file}, line {line}: {why}")]
    Line {
        file: &'static str,
        line: usize,
        why: &'static str,
    },
    #[error("{file} has {found} lines and not {expected}")]
    Lines {
        file: &'static str,
        found: usize,
        expected: usize,
    },
    #[error("the file \"about\" says neither the day nor the number of lines")]
    About,
}

/// Where each range begins and whose it is. A gap is a range of nobody.
struct Ranges<A> {
    starts: Vec<A>,
    countries: Vec<u8>,
}

struct List {
    v4: Ranges<u32>,
    v6: Ranges<u128>,
    /// The first is nobody.
    codes: Vec<String>,
    source: CountrySource,
}

/// Cheap to clone. Without a list every address is without a country.
#[derive(Clone, Default)]
pub struct Countries(Option<Arc<List>>);

impl fmt::Debug for Countries {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let date = self.0.as_ref().map(|list| &list.source.date);
        f.debug_tuple("Countries").field(&date).finish()
    }
}

impl Countries {
    pub const fn none() -> Self {
        Self(None)
    }

    /// Reads the list, or goes on without one and says so in the log.
    pub fn load(directory: &Path) -> Self {
        match Self::open(directory) {
            Ok(countries) => {
                let date = countries.source().map(|source| source.date);
                tracing::info!(date, "list of countries");
                countries
            }
            Err(error) => {
                tracing::error!(
                    directory = %directory.display(), %error,
                    "no list of countries: sign-ins are shown without one, and nobody is warned"
                );
                Self::none()
            }
        }
    }

    /// Half a list is refused: it would be wrong in silence.
    pub fn open(directory: &Path) -> Result<Self, ListError> {
        let about = About::read(directory)?;
        let mut codes = vec![String::new()];
        let v4 = read(directory, "ipv4.csv", about.v4, &mut codes, |text| {
            text.parse::<Ipv4Addr>().ok().map(u32::from)
        })?;
        let v6 = read(directory, "ipv6.csv", about.v6, &mut codes, |text| {
            text.parse::<Ipv6Addr>().ok().map(u128::from)
        })?;
        let source = CountrySource {
            text: TEXT,
            url: URL,
            date: about.date,
        };
        Ok(Self(Some(Arc::new(List {
            v4,
            v6,
            codes,
            source,
        }))))
    }

    pub fn source(&self) -> Option<CountrySource> {
        self.0.as_ref().map(|list| list.source.clone())
    }

    pub const fn known(&self) -> bool {
        self.0.is_some()
    }

    /// Two capital letters. None for an address inside a private network, whatever the list
    /// says.
    pub fn of(&self, address: IpAddr) -> Option<&str> {
        let list = self.0.as_deref()?;
        let address = address.to_canonical();
        if private(address) {
            return None;
        }
        let country = match address {
            IpAddr::V4(address) => list.v4.of(address.into()),
            IpAddr::V6(address) => list.v6.of(address.into()),
        };
        (country != NOBODY).then(|| list.codes[usize::from(country)].as_str())
    }
}

/// Not an address on the internet: at home, in an office, in this machine, or between a mobile
/// network and its customers.
pub fn private(address: IpAddr) -> bool {
    match address.to_canonical() {
        IpAddr::V4(address) => {
            let [a, b, ..] = address.octets();
            address.is_private()
                || address.is_loopback()
                || address.is_link_local()
                || a == 0
                || a >= 224
                || (a == 100 && (64..128).contains(&b))
        }
        IpAddr::V6(address) => {
            address.is_loopback()
                || address.is_unspecified()
                || address.is_unique_local()
                || address.is_unicast_link_local()
                || address.is_multicast()
        }
    }
}

/// The network around an address, as people know one: mobile phones and IPv6 change the rest
/// all the time.
pub fn network(address: IpAddr) -> IpNetwork {
    let address = address.to_canonical();
    let length = if address.is_ipv4() { 24 } else { 48 };
    let around = IpNetwork::new(address, length).unwrap_or_else(|_| address.into());
    IpNetwork::new(around.network(), length).unwrap_or(around)
}

struct About {
    date: String,
    v4: usize,
    v6: usize,
}

impl About {
    fn read(directory: &Path) -> Result<Self, ListError> {
        let file = "about";
        let mut text = String::new();
        File::open(directory.join(file))
            .and_then(|about| about.take(1000).read_to_string(&mut text))
            .map_err(|error| ListError::Read { file, error })?;
        let of = |name: &str| {
            let mut lines = text.lines().filter_map(|line| line.split_once(' '));
            lines.find(|(key, _)| *key == name).map(|(_, value)| value)
        };
        let count = |name| of(name).and_then(|text| text.parse().ok());
        let date = of("date").filter(|day| Date::parse(day, &Iso8601::DATE).is_ok());
        match (date, count("ipv4"), count("ipv6")) {
            (Some(date), Some(v4), Some(v6)) => Ok(Self {
                date: date.to_owned(),
                v4,
                v6,
            }),
            _ => Err(ListError::About),
        }
    }
}

trait Next: Copy + Ord {
    /// `None` after the last address of all.
    fn next(self) -> Option<Self>;
    const FIRST: Self;
}

impl Next for u32 {
    fn next(self) -> Option<Self> {
        self.checked_add(1)
    }
    const FIRST: Self = 0;
}

impl Next for u128 {
    fn next(self) -> Option<Self> {
        self.checked_add(1)
    }
    const FIRST: Self = 0;
}

impl<A: Next> Ranges<A> {
    fn of(&self, address: A) -> u8 {
        let after = self.starts.partition_point(|start| *start <= address);
        after
            .checked_sub(1)
            .map_or(NOBODY, |index| self.countries[index])
    }

    fn push(&mut self, start: A, country: u8) {
        if self.countries.last() != Some(&country) {
            self.starts.push(start);
            self.countries.push(country);
        }
    }
}

/// Line by line, so that the text is never in memory as a whole.
fn read<A: Next>(
    directory: &Path,
    file: &'static str,
    expected: usize,
    codes: &mut Vec<String>,
    address: impl Fn(&str) -> Option<A>,
) -> Result<Ranges<A>, ListError> {
    let failed = |error| ListError::Read { file, error };
    let mut reader = BufReader::new(File::open(directory.join(file)).map_err(failed)?);
    let mut ranges = Ranges {
        starts: Vec::new(),
        countries: Vec::new(),
    };
    // Up to where everything is known. `None`: to the end.
    let mut next = Some(A::FIRST);
    let mut text = String::new();
    let mut line = 0;
    loop {
        text.clear();
        let length = (&mut reader)
            .take(LONGEST_LINE)
            .read_line(&mut text)
            .map_err(failed)?;
        if length == 0 {
            break;
        }
        line += 1;
        let wrong = |why| ListError::Line { file, line, why };
        let whole = text.strip_suffix('\n').ok_or(wrong("it has no end"))?;
        let mut parts = whole.trim_end_matches('\r').split(',');
        let (Some(first), Some(last), Some(code), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(wrong("not a first and a last address and a country"));
        };
        let (Some(first), Some(last)) = (address(first), address(last)) else {
            return Err(wrong("not an address"));
        };
        if first > last || next.is_none_or(|next| first < next) {
            return Err(wrong("not in order"));
        }
        if code.len() != 2 || !code.bytes().all(|byte| byte.is_ascii_uppercase()) {
            return Err(wrong("not a country"));
        }
        let known = codes.iter().position(|known| known == code);
        let country = known.unwrap_or_else(|| {
            codes.push(code.to_owned());
            codes.len() - 1
        });
        let country = u8::try_from(country).map_err(|_| wrong("too many countries"))?;
        if let Some(gap) = next.filter(|next| *next < first) {
            ranges.push(gap, NOBODY);
        }
        ranges.push(first, country);
        next = last.next();
    }
    if line != expected {
        return Err(ListError::Lines {
            file,
            found: line,
            expected,
        });
    }
    if let Some(gap) = next {
        ranges.push(gap, NOBODY);
    }
    ranges.starts.shrink_to_fit();
    ranges.countries.shrink_to_fit();
    Ok(ranges)
}

#[cfg(test)]
mod tests {
    use std::{fs, path::PathBuf};

    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(v4: &str, v6: &str) -> Self {
            let lines = |text: &str| text.lines().count();
            let about = format!("date 2026-12-01\nipv4 {}\nipv6 {}\n", lines(v4), lines(v6));
            Self::with(&about, v4, v6)
        }

        fn with(about: &str, v4: &str, v6: &str) -> Self {
            let path = std::env::temp_dir().join(format!("countries-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&path).unwrap();
            fs::write(path.join("about"), about).unwrap();
            fs::write(path.join("ipv4.csv"), v4).unwrap();
            fs::write(path.join("ipv6.csv"), v6).unwrap();
            Self(path)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const V4: &str = "1.0.0.0,1.0.0.255,AU\n1.0.1.0,1.0.1.0,CN\n8.8.8.0,8.8.8.255,US\n\
                      10.0.0.0,10.255.255.255,US\n223.255.255.0,223.255.255.255,AU\n";
    const V6: &str = "2001:200::,2001:200:ffff:ffff:ffff:ffff:ffff:ffff,JP\n\
                      2a00::1,2a00::1,DE\n2a00::2,2a00::ff,FR\n";

    fn of<'a>(countries: &'a Countries, address: &str) -> Option<&'a str> {
        countries.of(address.parse().unwrap())
    }

    #[test]
    fn an_address_is_found_at_both_ends_and_not_beside_them() {
        let folder = Folder::new(V4, V6);
        let countries = Countries::open(&folder.0).unwrap();
        for (address, expected) in [
            ("0.255.255.255", None),
            ("1.0.0.0", Some("AU")),
            ("1.0.0.255", Some("AU")),
            ("1.0.1.0", Some("CN")),
            ("1.0.1.1", None),
            ("8.8.7.255", None),
            ("8.8.8.8", Some("US")),
            ("8.8.9.0", None),
            ("223.255.255.255", Some("AU")),
            ("2001:1ff:ffff:ffff:ffff:ffff:ffff:ffff", None),
            ("2001:200::", Some("JP")),
            ("2001:200:ffff:ffff:ffff:ffff:ffff:ffff", Some("JP")),
            ("2001:201::", None),
            // Finer than one network of IPv6.
            ("2a00::1", Some("DE")),
            ("2a00::2", Some("FR")),
            ("2a00::100", None),
            // An address of version 4, as some programs write it.
            ("::ffff:8.8.8.8", Some("US")),
        ] {
            assert_eq!(of(&countries, address), expected, "{address}");
        }
        let source = countries.source().unwrap();
        assert_eq!(source.text, "IP Geolocation by DB-IP");
        assert_eq!(
            (source.url, &*source.date),
            ("https://db-ip.com", "2026-12-01")
        );
    }

    #[test]
    fn a_private_address_has_no_country_whatever_the_list_says() {
        let folder = Folder::new(
            "0.0.0.0,255.255.255.255,US\n",
            "::,ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff,US\n",
        );
        let countries = Countries::open(&folder.0).unwrap();
        for address in [
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "127.0.0.1",
            "169.254.1.1",
            "100.64.0.1",
            "100.127.255.255",
            "0.0.0.0",
            "255.255.255.255",
            "::1",
            "::",
            "fd00::1",
            "fe80::1",
            "::ffff:192.168.1.1",
        ] {
            assert_eq!(of(&countries, address), None, "{address}");
        }
        for address in ["100.63.255.255", "100.128.0.0", "172.32.0.1", "2001:db8::1"] {
            assert_eq!(of(&countries, address), Some("US"), "{address}");
        }
    }

    #[test]
    fn a_damaged_list_is_refused_as_a_whole_and_nothing_stops() {
        let good = Folder::new(V4, V6);
        assert!(Countries::load(&good.0).known());
        let about = "date 2026-12-01\nipv4 5\nipv6 3\n";
        let bad = [
            (about, &V4[..V4.len() - 1], V6),
            (about, "1.0.0.0,1.0.0.255,AU\n", V6),
            (about, V4, ""),
            (about, &V4.replace("CN", "cn"), V6),
            (about, &V4.replace("CN", "CHN"), V6),
            (
                about,
                &V4.replace("1.0.1.0,1.0.1.0", "1.0.0.255,1.0.1.0"),
                V6,
            ),
            (
                about,
                &V4.replace("8.8.8.0,8.8.8.255", "8.8.8.255,8.8.8.0"),
                V6,
            ),
            (about, &V4.replace("8.8.8.0", "8.8.8"), V6),
            (about, &V4.replace(",US", ""), V6),
            (about, &"x".repeat(1_000_000), V6),
            (about, V4, V4),
            ("date yesterday\nipv4 5\nipv6 3\n", V4, V6),
            ("", V4, V6),
        ];
        for (number, (about, v4, v6)) in bad.into_iter().enumerate() {
            let folder = Folder::with(about, v4, v6);
            assert!(Countries::open(&folder.0).is_err(), "{number}");
            let countries = Countries::load(&folder.0);
            assert!(
                !countries.known() && countries.source().is_none(),
                "{number}"
            );
            assert_eq!(of(&countries, "8.8.8.8"), None, "{number}");
        }
        assert!(!Countries::load(Path::new("/nowhere")).known());
    }

    #[test]
    fn a_network_is_what_people_call_one() {
        let around = |address: &str| network(address.parse().unwrap()).to_string();
        assert_eq!(around("198.51.100.23"), "198.51.100.0/24");
        assert_eq!(around("::ffff:198.51.100.23"), "198.51.100.0/24");
        assert_eq!(around("2001:db8:1:2::9"), "2001:db8:1::/48");
    }
}
