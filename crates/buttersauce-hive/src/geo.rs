//! Universal Real-World Geo & Grounding Engine.
//! Combines Google Places (optional), proximity-bounded Overpass API, Nominatim/Photon OSM,
//! and Gemini Grounding fallback for accurate worldwide POI lookup + route deep links.

use std::collections::HashSet;
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use buttersauce_blackboard::Blackboard;
use buttersauce_events::{BusTopic, ButtersauceEvent, HudSlot, UiDirective};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::location::{self, SharedLocation};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeoStop {
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    pub address: String,
    pub category: String,
    pub open_now: Option<bool>,
    pub rating: Option<f64>,
    pub distance_km: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeoResolution {
    pub ok: bool,
    pub query: String,
    pub origin_lat: f64,
    pub origin_lon: f64,
    pub stops: Vec<GeoStop>,
    pub waze_url: Option<String>,
    pub google_maps_url: Option<String>,
    pub apple_maps_url: Option<String>,
    pub source: String,
}

static LAST_GEO: OnceLock<RwLock<Option<GeoResolution>>> = OnceLock::new();

fn last_geo_store() -> &'static RwLock<Option<GeoResolution>> {
    LAST_GEO.get_or_init(|| RwLock::new(None))
}

pub fn set_last_resolution(res: &GeoResolution) {
    if let Ok(mut guard) = last_geo_store().write() {
        *guard = Some(res.clone());
    }
}

pub fn last_resolution() -> Option<GeoResolution> {
    last_geo_store().read().ok().and_then(|guard| guard.clone())
}

pub fn deep_links(lat: f64, lon: f64, label: &str) -> (String, String, String) {
    let enc: String = urlencoding_simple(label);
    let waze = format!("https://waze.com/ul?ll={lat:.6},{lon:.6}&navigate=yes");
    let gmaps = format!("https://www.google.com/maps/dir/?api=1&destination={lat:.6},{lon:.6}");
    let amaps = format!("https://maps.apple.com/?daddr={lat:.6},{lon:.6}&q={enc}");
    (waze, gmaps, amaps)
}

fn urlencoding_simple(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
            b' ' => "+".to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn haversine_km(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let r = 6371.0_f64;
    let dlat = (lat2 - lat1).to_radians();
    let dlon = (lon2 - lon1).to_radians();
    let a = (dlat / 2.0).sin().powi(2)
        + lat1.to_radians().cos() * lat2.to_radians().cos() * (dlon / 2.0).sin().powi(2);
    2.0 * r * a.sqrt().asin()
}

fn strip_geo_filler(lower: &str) -> String {
    let mut s = lower.trim().to_string();
    for prefix in [
        "open your gps and find ",
        "open the map and find ",
        "open geomap and find ",
        "can you find me ",
        "can you find ",
        "find me ",
        "find ",
        "search for ",
        "search ",
        "look for ",
        "where is the ",
        "where is ",
    ] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.trim().to_string();
        }
    }
    for token in [
        "within a smaller radius",
        "in a smaller radius",
        "smaller radius",
        "closest ",
        "closer ",
        "nearest ",
        "nearby ",
        " near me",
        " around here",
        " close by",
        " right now",
        " please",
        " vicini",
        " vicino",
        " mais perto",
    ] {
        s = s.replace(token, " ");
    }
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_matches(|c: char| !c.is_alphanumeric() && c != ' ')
        .trim()
        .to_string()
}

fn normalize_geo_query(raw: &str) -> String {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    if trimmed.is_empty()
        || matches!(
            lower.as_str(),
            "nearby"
                | "nearby place"
                | "nearby places"
                | "food"
                | "eat"
                | "hungry"
                | "something to eat"
                | "places to eat"
        )
    {
        return "restaurant".to_string();
    }
    let stripped = strip_geo_filler(&lower);
    let cand = if stripped.is_empty() {
        lower.as_str()
    } else {
        stripped.as_str()
    };
    if matches!(
        cand,
        "place"
            | "places"
            | "nearby"
            | "nearby place"
            | "nearby places"
            | "food"
            | "eat"
            | "hungry"
            | "something to eat"
            | "places to eat"
            | "restaurant"
            | "restaurants"
            | "ristorante"
            | "trattoria"
    ) {
        "restaurant".to_string()
    } else if matches!(
        cand,
        "coffee" | "coffee shop" | "espresso" | "cafe" | "cafes"
    ) {
        "cafe".to_string()
    } else if matches!(
        cand,
        "drugstore" | "pharmacy" | "pharmacies" | "farmacia" | "chemist"
    ) {
        "pharmacy".to_string()
    } else if matches!(
        cand,
        "grocery" | "grocery store" | "supermarket" | "supermarkets" | "supermercato"
    ) {
        "supermarket".to_string()
    } else if cand.contains("gas station")
        || cand.contains("guest station")
        || cand.contains("petrol")
        || cand.contains("fuel")
        || cand.contains("benzina")
        || cand.contains("distributore")
        || cand.contains("posto de gasolina")
        || cand.contains("заправ")
    {
        "fuel".to_string()
    } else if cand.contains("dhl") {
        "dhl".to_string()
    } else if cand.contains("post office")
        || cand.contains("parcel")
        || cand.contains("courier")
        || cand == "poste"
    {
        "post_office".to_string()
    } else if matches!(cand, "atm" | "cash machine" | "bancomat") {
        "atm".to_string()
    } else if matches!(cand, "bank" | "banks" | "banca") {
        "bank".to_string()
    } else if matches!(
        cand,
        "hospital" | "hospitals" | "ospedale" | "emergency room" | "clinic"
    ) {
        "hospital".to_string()
    } else if matches!(cand, "parking" | "car park" | "parcheggio") {
        "parking".to_string()
    } else if matches!(cand, "hotel" | "hotels" | "albergo") {
        "hotel".to_string()
    } else if cand.contains("print shop")
        || cand.contains("printshop")
        || cand.contains("copy shop")
        || cand.contains("copyshop")
        || cand.contains("copisteria")
        || cand.contains("tipografia")
        || cand == "printer"
        || cand == "printers"
    {
        "copyshop".to_string()
    } else if cand.contains("bakery")
        || cand.contains("bakeries")
        || cand.contains("panificio")
        || cand.contains("forno")
    {
        "bakery".to_string()
    } else if cand.contains("library") || cand.contains("libraries") || cand.contains("biblioteca")
    {
        "library".to_string()
    } else if cand.contains("dentist") || cand.contains("dentista") {
        "dentist".to_string()
    } else if cand.contains("florist") || cand.contains("fioraio") || cand.contains("fiorista") {
        "florist".to_string()
    } else if cand.contains("laundry")
        || cand.contains("laundromat")
        || cand.contains("lavanderia")
        || cand.contains("dry cleaner")
    {
        "laundry".to_string()
    } else if cand.contains("bookstore")
        || cand.contains("bookshop")
        || cand.contains("book store")
        || cand.contains("libreria")
    {
        "bookstore".to_string()
    } else if cand.contains("museum") || cand.contains("museo") {
        "museum".to_string()
    } else if cand.contains("hardware") || cand.contains("ferramenta") {
        "hardware".to_string()
    } else if cand.contains("veterinar") {
        "veterinary".to_string()
    } else if cand.contains("tailor") || cand.contains("sartoria") || cand.contains("sarto") {
        "tailor".to_string()
    } else if stripped.is_empty() {
        trimmed.to_string()
    } else {
        stripped
    }
}

fn osm_category_tag(normalized_query: &str) -> Option<(&'static str, &'static str)> {
    match normalized_query.to_ascii_lowercase().as_str() {
        "fuel" => Some(("amenity", "fuel")),
        "restaurant" => Some(("amenity", "restaurant")),
        "cafe" => Some(("amenity", "cafe")),
        "pharmacy" => Some(("amenity", "pharmacy")),
        "supermarket" => Some(("shop", "supermarket")),
        "bank" => Some(("amenity", "bank")),
        "atm" => Some(("amenity", "atm")),
        "hospital" => Some(("amenity", "hospital")),
        "post_office" => Some(("amenity", "post_office")),
        "parking" => Some(("amenity", "parking")),
        "hotel" => Some(("tourism", "hotel")),
        "copyshop" => Some(("shop", "copyshop")),
        "bakery" => Some(("shop", "bakery")),
        "library" => Some(("amenity", "library")),
        "dentist" => Some(("amenity", "dentist")),
        "florist" => Some(("shop", "florist")),
        "laundry" => Some(("shop", "laundry")),
        "bookstore" => Some(("shop", "books")),
        "museum" => Some(("tourism", "museum")),
        "hardware" => Some(("shop", "hardware")),
        "veterinary" => Some(("amenity", "veterinary")),
        "tailor" => Some(("shop", "tailor")),
        _ => None,
    }
}

fn osm_overpass_filter(normalized_query: &str) -> Option<&'static str> {
    match normalized_query.to_ascii_lowercase().as_str() {
        "fuel" => Some(r#"[amenity="fuel"]"#),
        "restaurant" => Some(r#"[amenity~"^(restaurant|fast_food|trattoria|pizzeria)$"]"#),
        "cafe" => Some(r#"[amenity~"^(cafe|bar)$"]"#),
        "pharmacy" => Some(r#"[amenity="pharmacy"]"#),
        "supermarket" => Some(r#"[shop~"^(supermarket|convenience|grocery)$"]"#),
        "bank" => Some(r#"[amenity="bank"]"#),
        "atm" => Some(r#"[amenity="atm"]"#),
        "hospital" => Some(r#"[amenity~"^(hospital|clinic|doctors)$"]"#),
        "post_office" => Some(r#"[amenity~"^(post_office|parcel_locker)$"]"#),
        "parking" => Some(r#"[amenity="parking"]"#),
        "hotel" => Some(r#"[tourism~"^(hotel|guest_house|motel)$"]"#),
        "copyshop" => Some(r#"[shop~"^(copyshop|printer)$"]"#),
        "bakery" => Some(r#"[shop="bakery"]"#),
        "library" => Some(r#"[amenity="library"]"#),
        "dentist" => Some(r#"[amenity="dentist"]"#),
        "florist" => Some(r#"[shop="florist"]"#),
        "laundry" => Some(r#"[shop~"^(laundry|dry_cleaning)$"]"#),
        "bookstore" => Some(r#"[shop="books"]"#),
        "museum" => Some(r#"[tourism="museum"]"#),
        "hardware" => Some(r#"[shop~"^(hardware|doityourself)$"]"#),
        "veterinary" => Some(r#"[amenity="veterinary"]"#),
        "tailor" => Some(r#"[shop="tailor"]"#),
        _ => None,
    }
}

fn parse_overpass_stops(
    v: &Value,
    fallback_label: &str,
    origin_lat: f64,
    origin_lon: f64,
    max_km: f64,
) -> Vec<GeoStop> {
    let Some(elements) = v.get("elements").and_then(|x| x.as_array()) else {
        return Vec::new();
    };
    let mut stops = Vec::new();
    for el in elements {
        let lat = el
            .get("lat")
            .and_then(|x| x.as_f64())
            .or_else(|| el.pointer("/center/lat").and_then(|x| x.as_f64()))
            .unwrap_or(0.0);
        let lon = el
            .get("lon")
            .and_then(|x| x.as_f64())
            .or_else(|| el.pointer("/center/lon").and_then(|x| x.as_f64()))
            .unwrap_or(0.0);
        if lat == 0.0 && lon == 0.0 {
            continue;
        }
        let dist = haversine_km(origin_lat, origin_lon, lat, lon);
        if dist > max_km {
            continue;
        }
        let tags = el.get("tags");
        let tag_str = |k: &str| -> Option<String> {
            tags.and_then(|t| t.get(k))
                .and_then(|x| x.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let street = tag_str("addr:street");
        let city = tag_str("addr:city");
        let Some(name) = named_poi_label(
            tag_str("name")
                .or_else(|| tag_str("brand"))
                .or_else(|| tag_str("operator"))
                .as_deref(),
            street.as_deref(),
            city.as_deref(),
            fallback_label,
        ) else {
            continue;
        };
        let mut addr_parts = Vec::new();
        for key in [
            "addr:street",
            "addr:housenumber",
            "addr:postcode",
            "addr:city",
        ] {
            if let Some(val) = tag_str(key) {
                addr_parts.push(val);
            }
        }
        let address = addr_parts.join(", ");
        let category = tag_str("amenity")
            .or_else(|| tag_str("shop"))
            .or_else(|| tag_str("tourism"))
            .unwrap_or_else(|| fallback_label.to_string());
        stops.push(GeoStop {
            name,
            lat,
            lon,
            address,
            category,
            open_now: None,
            rating: None,
            distance_km: dist,
        });
    }
    merge_and_rank_stops(vec![stops], max_km, 8)
}

fn is_business_osm_key(key: &str) -> bool {
    matches!(
        key.trim().to_ascii_lowercase().as_str(),
        "amenity"
            | "shop"
            | "tourism"
            | "craft"
            | "office"
            | "leisure"
            | "healthcare"
            | "emergency"
            | "club"
    )
}

fn is_geographic_osm_key(key: &str) -> bool {
    matches!(
        key.trim().to_ascii_lowercase().as_str(),
        "highway"
            | "waterway"
            | "natural"
            | "place"
            | "boundary"
            | "landuse"
            | "railway"
            | "power"
            | "geological"
    )
}

fn is_street_label(name: &str) -> bool {
    let low = name.trim().to_ascii_lowercase();
    [
        "via ",
        "viale ",
        "corso ",
        "piazza ",
        "piazzale ",
        "largo ",
        "vicolo ",
        "contrada ",
        "strada ",
        "rua ",
        "avenida ",
        "calle ",
        "street ",
        "road ",
    ]
    .iter()
    .any(|prefix| low.starts_with(prefix))
}

fn named_poi_label(
    name: Option<&str>,
    street: Option<&str>,
    city: Option<&str>,
    fallback: &str,
) -> Option<String> {
    let name = name.map(str::trim).filter(|s| s.len() >= 2)?;
    let low = name.to_ascii_lowercase();
    if is_street_label(&low) {
        return None;
    }
    if street.is_some_and(|s| low == s.trim().to_ascii_lowercase()) {
        return None;
    }
    if city.is_some_and(|c| low == c.trim().to_ascii_lowercase()) {
        return None;
    }
    let fallback_low = fallback.trim().to_ascii_lowercase();
    if !fallback_low.is_empty() && (low == fallback_low || low == fallback_low.replace('_', " ")) {
        return None;
    }
    Some(name.to_string())
}

fn merge_and_rank_stops(lists: Vec<Vec<GeoStop>>, max_km: f64, limit: usize) -> Vec<GeoStop> {
    let mut all: Vec<GeoStop> = lists
        .into_iter()
        .flatten()
        .filter(|s| {
            s.distance_km.is_finite()
                && s.distance_km <= max_km
                && named_poi_label(Some(&s.name), None, None, &s.category).is_some()
        })
        .collect();
    all.sort_by(|a, b| a.distance_km.total_cmp(&b.distance_km));
    let mut deduped: Vec<GeoStop> = Vec::new();
    let mut seen_coords: HashSet<String> = HashSet::new();
    for stop in all {
        let key = format!(
            "{}:{:.3}:{:.3}",
            stop.name.trim().to_ascii_lowercase(),
            stop.lat,
            stop.lon
        );
        if !seen_coords.insert(key) {
            continue;
        }
        let near_dup = deduped.iter().any(|existing| {
            existing.name.eq_ignore_ascii_case(&stop.name)
                && haversine_km(existing.lat, existing.lon, stop.lat, stop.lon) < 0.08
        });
        if near_dup {
            continue;
        }
        deduped.push(stop);
        if deduped.len() >= limit {
            break;
        }
    }
    deduped
}

async fn resolve_overpass_once(
    client: &reqwest::Client,
    overpass_ql: &str,
    fallback_label: &str,
    origin_lat: f64,
    origin_lon: f64,
    max_km: f64,
) -> Vec<GeoStop> {
    for endpoint in [
        "https://overpass-api.de/api/interpreter",
        "https://overpass.kumi.systems/api/interpreter",
    ] {
        let Ok(resp) = client
            .post(endpoint)
            .header("User-Agent", "BUTTERSAUCE-GeoRadar/0.2 (local-assistant)")
            .form(&[("data", overpass_ql)])
            .send()
            .await
        else {
            continue;
        };
        if !resp.status().is_success() {
            continue;
        }
        let Ok(val) = resp.json::<Value>().await else {
            continue;
        };
        let stops = parse_overpass_stops(&val, fallback_label, origin_lat, origin_lon, max_km);
        if !stops.is_empty() {
            return stops;
        }
    }
    Vec::new()
}

async fn resolve_overpass(
    client: &reqwest::Client,
    norm_q: &str,
    origin_lat: f64,
    origin_lon: f64,
) -> Vec<GeoStop> {
    let filter_tag = osm_overpass_filter(norm_q);
    let safe_name: String = norm_q
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == ' ' || *c == '-')
        .collect::<String>()
        .trim()
        .to_string();
    if filter_tag.is_none() && safe_name.len() < 2 {
        return Vec::new();
    }
    let radius_m = 10_000_u32;
    let ql = if let Some(tag) = filter_tag {
        format!(
            "[out:json][timeout:3];nwr{tag}(around:{radius_m},{origin_lat:.6},{origin_lon:.6});out center 10;"
        )
    } else {
        format!(
            "[out:json][timeout:3];(nwr[\"name\"~\"{safe_name}\",i](around:{radius_m},{origin_lat:.6},{origin_lon:.6});nwr[\"brand\"~\"{safe_name}\",i](around:{radius_m},{origin_lat:.6},{origin_lon:.6});nwr[\"operator\"~\"{safe_name}\",i](around:{radius_m},{origin_lat:.6},{origin_lon:.6}););out center 10;"
        )
    };
    let fast_client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap_or_else(|_| client.clone());
    resolve_overpass_once(&fast_client, &ql, norm_q, origin_lat, origin_lon, 15.0).await
}

fn parse_photon_stops(
    v: &Value,
    q: &str,
    origin_lat: f64,
    origin_lon: f64,
    max_km: f64,
) -> Vec<GeoStop> {
    let Some(features) = v.get("features").and_then(|x| x.as_array()) else {
        return Vec::new();
    };
    let mut stops = Vec::new();
    for feat in features {
        let Some(coords) = feat
            .get("geometry")
            .and_then(|g| g.get("coordinates"))
            .and_then(|c| c.as_array())
        else {
            continue;
        };
        if coords.len() < 2 {
            continue;
        }
        let Some(lon) = coords[0].as_f64() else {
            continue;
        };
        let Some(lat) = coords[1].as_f64() else {
            continue;
        };
        if lat == 0.0 && lon == 0.0 {
            continue;
        }
        let dist = haversine_km(origin_lat, origin_lon, lat, lon);
        if dist > max_km {
            continue;
        }
        let props = feat.get("properties");
        let str_prop = |k: &str| -> Option<String> {
            props
                .and_then(|p| p.get(k))
                .and_then(|x| x.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let mut addr_parts = Vec::new();
        for key in [
            "street",
            "housenumber",
            "postcode",
            "city",
            "state",
            "country",
        ] {
            if let Some(val) = str_prop(key) {
                addr_parts.push(val);
            }
        }
        let address = addr_parts.join(", ");
        let feature_type = str_prop("type").unwrap_or_default().to_ascii_lowercase();
        if matches!(
            feature_type.as_str(),
            "street" | "locality" | "district" | "city" | "county" | "state"
        ) {
            continue;
        }
        let osm_key = str_prop("osm_key").unwrap_or_default();
        if is_geographic_osm_key(&osm_key) || osm_key.eq_ignore_ascii_case("highway") {
            continue;
        }
        if !osm_key.is_empty() && !is_business_osm_key(&osm_key) {
            continue;
        }
        if feature_type == "house" && !osm_key.is_empty() && !is_business_osm_key(&osm_key) {
            continue;
        }
        let Some(name) = named_poi_label(
            str_prop("name").as_deref(),
            str_prop("street").as_deref(),
            str_prop("city").as_deref(),
            q,
        ) else {
            continue;
        };
        let category = str_prop("osm_value")
            .or_else(|| str_prop("osm_key"))
            .unwrap_or_else(|| "place".to_string());
        stops.push(GeoStop {
            name,
            lat,
            lon,
            address,
            category,
            open_now: None,
            rating: None,
            distance_km: dist,
        });
    }
    stops.sort_by(|a, b| a.distance_km.total_cmp(&b.distance_km));
    stops
}

async fn resolve_photon(
    client: &reqwest::Client,
    q: &str,
    osm_tag: Option<(&str, &str)>,
    origin_lat: f64,
    origin_lon: f64,
) -> Vec<GeoStop> {
    let url = if let Some((k, v)) = osm_tag {
        format!(
            "https://photon.komoot.io/api/?q=a&osm_tag={}:{}&lat={origin_lat:.6}&lon={origin_lon:.6}&limit=10",
            urlencoding_simple(k),
            urlencoding_simple(v)
        )
    } else {
        format!(
            "https://photon.komoot.io/api/?q={}&lat={origin_lat:.6}&lon={origin_lon:.6}&limit=10",
            urlencoding_simple(q)
        )
    };
    let Ok(resp) = client
        .get(&url)
        .header("User-Agent", "BUTTERSAUCE-GeoRadar/0.2 (local-assistant)")
        .send()
        .await
    else {
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let Ok(val) = resp.json::<Value>().await else {
        return Vec::new();
    };
    let fallback_label = osm_tag.map(|(_, v)| v).unwrap_or(q);
    parse_photon_stops(&val, fallback_label, origin_lat, origin_lon, 35.0)
}

fn parse_nominatim_stops(
    arr: &[Value],
    fallback_q: &str,
    origin_lat: f64,
    origin_lon: f64,
) -> Vec<GeoStop> {
    let mut stops = Vec::new();
    for item in arr {
        let lat = item["lat"]
            .as_str()
            .and_then(|s| s.parse::<f64>().ok())
            .or_else(|| item["lat"].as_f64())
            .unwrap_or(0.0);
        let lon = item["lon"]
            .as_str()
            .and_then(|s| s.parse::<f64>().ok())
            .or_else(|| item["lon"].as_f64())
            .unwrap_or(0.0);
        if lat == 0.0 && lon == 0.0 {
            continue;
        }
        let address = item["display_name"].as_str().unwrap_or("").to_string();
        let class = item["class"].as_str().unwrap_or("");
        if class == "highway"
            || item["type"].as_str() == Some("street")
            || is_geographic_osm_key(class)
        {
            continue;
        }
        if !class.is_empty() && !is_business_osm_key(class) {
            continue;
        }
        let street = item
            .pointer("/address/road")
            .and_then(|v| v.as_str())
            .or_else(|| item.pointer("/address/street").and_then(|v| v.as_str()));
        let city = item
            .pointer("/address/city")
            .and_then(|v| v.as_str())
            .or_else(|| item.pointer("/address/town").and_then(|v| v.as_str()))
            .or_else(|| item.pointer("/address/village").and_then(|v| v.as_str()));
        let Some(name) = named_poi_label(item["name"].as_str(), street, city, fallback_q) else {
            continue;
        };
        let category = item["type"]
            .as_str()
            .or_else(|| item["category"].as_str())
            .unwrap_or("place")
            .to_string();
        stops.push(GeoStop {
            name,
            lat,
            lon,
            address,
            category,
            open_now: None,
            rating: None,
            distance_km: haversine_km(origin_lat, origin_lon, lat, lon),
        });
    }
    stops.sort_by(|a, b| a.distance_km.total_cmp(&b.distance_km));
    stops
}

async fn resolve_nominatim(
    client: &reqwest::Client,
    q: &str,
    origin_lat: f64,
    origin_lon: f64,
    delta: f64,
) -> Vec<GeoStop> {
    let url = format!(
        "https://nominatim.openstreetmap.org/search?format=jsonv2&addressdetails=1&limit=8&bounded=1&viewbox={:.6},{:.6},{:.6},{:.6}&q={}",
        origin_lon - delta,
        origin_lat + delta,
        origin_lon + delta,
        origin_lat - delta,
        urlencoding_simple(q)
    );
    let Ok(resp) = client
        .get(&url)
        .header("User-Agent", "BUTTERSAUCE-GeoRadar/0.2 (local-assistant)")
        .send()
        .await
    else {
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let Ok(arr) = resp.json::<Vec<Value>>().await else {
        return Vec::new();
    };
    parse_nominatim_stops(&arr, q, origin_lat, origin_lon)
}

async fn resolve_nominatim_structured(
    client: &reqwest::Client,
    key: &str,
    val: &str,
    origin_lat: f64,
    origin_lon: f64,
    delta: f64,
) -> Vec<GeoStop> {
    let url = format!(
        "https://nominatim.openstreetmap.org/search?format=jsonv2&addressdetails=1&limit=8&bounded=1&viewbox={:.6},{:.6},{:.6},{:.6}&{}={}",
        origin_lon - delta,
        origin_lat + delta,
        origin_lon + delta,
        origin_lat - delta,
        urlencoding_simple(key),
        urlencoding_simple(val)
    );
    let Ok(resp) = client
        .get(&url)
        .header("User-Agent", "BUTTERSAUCE-GeoRadar/0.2 (local-assistant)")
        .send()
        .await
    else {
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let Ok(arr) = resp.json::<Vec<Value>>().await else {
        return Vec::new();
    };
    parse_nominatim_stops(&arr, val, origin_lat, origin_lon)
}

/// Open and update the desktop GeoMap HUD pane with resolved stop pin & route links.
pub async fn emit_geo_map_result(bb: &Blackboard, res: &GeoResolution) {
    if !res.ok {
        return;
    }
    let Some(top) = res.stops.first() else {
        return;
    };
    set_last_resolution(res);
    let payload = json!({
        "lat": top.lat,
        "lon": top.lon,
        "name": top.name,
        "label": top.name,
        "address": top.address,
        "hours": format_open_now(top.open_now),
        "origin_lat": res.origin_lat,
        "origin_lon": res.origin_lon,
        "stops": res.stops,
        "source": res.source,
        "waze_url": res.waze_url,
        "google_maps_url": res.google_maps_url,
        "apple_maps_url": res.apple_maps_url,
    });
    bb.emit(ButtersauceEvent::ui(UiDirective::OpenModule {
        window_id: "geo_map".into(),
        route: "map.html".into(),
        title: "BUTTERSAUCE · Map".into(),
        monitor_slot: HudSlot::CenterMap,
        payload: payload.clone(),
        always_on_top: Some(false),
        dismiss_ms: Some(300_000),
        ttl_secs: Some(300),
        user_initiated: Some(true),
    }))
    .await;
    bb.emit(ButtersauceEvent::ui(UiDirective::UpdateModule {
        window_id: "geo_map".into(),
        payload,
    }))
    .await;
}

/// Resolve any real-world place or query near (origin_lat, origin_lon) via Google Places,
/// Overpass/OSM bounded proximity search, or Gemini Grounding fallback.
pub async fn resolve_place(query: &str, origin_lat: f64, origin_lon: f64) -> GeoResolution {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    // 1) Try Google Places Text Search (New) if GOOGLE_MAPS_API_KEY is present.
    if let Ok(key) = std::env::var("GOOGLE_MAPS_API_KEY") {
        if !key.trim().is_empty() {
            let body = json!({
                "textQuery": query,
                "rankPreference": "DISTANCE",
                "locationBias": {
                    "circle": {
                        "center": { "latitude": origin_lat, "longitude": origin_lon },
                        "radius": 25000.0
                    }
                },
                "maxResultCount": 8
            });
            if let Ok(resp) = client
                .post("https://places.googleapis.com/v1/places:searchText")
                .header("X-Goog-Api-Key", key.trim())
                .header(
                    "X-Goog-FieldMask",
                    "places.displayName,places.formattedAddress,places.location,places.rating,places.currentOpeningHours.openNow,places.primaryType",
                )
                .json(&body)
                .send()
                .await
            {
                if resp.status().is_success() {
                    if let Ok(v) = resp.json::<Value>().await {
                        if let Some(arr) = v.get("places").and_then(|x| x.as_array()) {
                            let mut stops = Vec::new();
                            for p in arr {
                                let Some(name) = named_poi_label(
                                    p["displayName"]["text"].as_str(),
                                    None,
                                    None,
                                    query,
                                ) else {
                                    continue;
                                };
                                let lat = p["location"]["latitude"].as_f64().unwrap_or(0.0);
                                let lon = p["location"]["longitude"].as_f64().unwrap_or(0.0);
                                if lat == 0.0 && lon == 0.0 {
                                    continue;
                                }
                                stops.push(GeoStop {
                                    name,
                                    lat,
                                    lon,
                                    address: p["formattedAddress"].as_str().unwrap_or("").to_string(),
                                    category: p["primaryType"].as_str().unwrap_or("place").to_string(),
                                    open_now: p["currentOpeningHours"]["openNow"].as_bool(),
                                    rating: p["rating"].as_f64(),
                                    distance_km: haversine_km(origin_lat, origin_lon, lat, lon),
                                });
                            }
                            let stops = merge_and_rank_stops(vec![stops], 40.0, 8);
                            if !stops.is_empty() {
                                let (w, g, a) = deep_links(stops[0].lat, stops[0].lon, &stops[0].name);
                                let res = GeoResolution {
                                    ok: true,
                                    query: query.to_string(),
                                    origin_lat,
                                    origin_lon,
                                    stops,
                                    waze_url: Some(w),
                                    google_maps_url: Some(g),
                                    apple_maps_url: Some(a),
                                    source: "google_places_v1".into(),
                                };
                                set_last_resolution(&res);
                                return res;
                            }
                        }
                    }
                }
            }
        }
    }

    // 2) Sub-second zero-key proximity-bounded Nominatim + tagged Photon in parallel.
    let norm = normalize_geo_query(query);
    if let Some((tag_k, tag_v)) = osm_category_tag(&norm) {
        let (nom_q, nom_struct, pho_tag) = tokio::join!(
            resolve_nominatim(&client, &norm, origin_lat, origin_lon, 0.14),
            resolve_nominatim_structured(&client, tag_k, tag_v, origin_lat, origin_lon, 0.14),
            resolve_photon(&client, &norm, Some((tag_k, tag_v)), origin_lat, origin_lon),
        );
        let proximity = merge_and_rank_stops(vec![nom_q, nom_struct, pho_tag], 30.0, 8);
        if !proximity.is_empty() {
            let (w, g, a) = deep_links(proximity[0].lat, proximity[0].lon, &proximity[0].name);
            let res = GeoResolution {
                ok: true,
                query: query.to_string(),
                origin_lat,
                origin_lon,
                stops: proximity,
                waze_url: Some(w),
                google_maps_url: Some(g),
                apple_maps_url: Some(a),
                source: "osm_proximity".into(),
            };
            set_last_resolution(&res);
            return res;
        }
    }

    let raw_trimmed = query.trim();
    let (nominatim_stops, photon_stops) = tokio::join!(
        resolve_nominatim(&client, &norm, origin_lat, origin_lon, 0.25),
        resolve_photon(&client, &norm, None, origin_lat, origin_lon),
    );
    let mut hybrid = merge_and_rank_stops(vec![nominatim_stops, photon_stops], 35.0, 8);
    if hybrid.is_empty() && !raw_trimmed.is_empty() && raw_trimmed != norm {
        let (nom2, pho2) = tokio::join!(
            resolve_nominatim(&client, raw_trimmed, origin_lat, origin_lon, 0.25),
            resolve_photon(&client, raw_trimmed, None, origin_lat, origin_lon),
        );
        hybrid = merge_and_rank_stops(vec![nom2, pho2], 35.0, 8);
    }
    if hybrid.first().is_some_and(|s| s.distance_km <= 15.0) {
        let (w, g, a) = deep_links(hybrid[0].lat, hybrid[0].lon, &hybrid[0].name);
        let res = GeoResolution {
            ok: true,
            query: query.to_string(),
            origin_lat,
            origin_lon,
            stops: hybrid,
            waze_url: Some(w),
            google_maps_url: Some(g),
            apple_maps_url: Some(a),
            source: "osm_hybrid".into(),
        };
        set_last_resolution(&res);
        return res;
    }

    // 3) Gemini Google Search Grounding fallback (also enriches distant/missing brand stops).
    if let Ok(key) = std::env::var("GEMINI_API_KEY").or_else(|_| std::env::var("GOOGLE_API_KEY")) {
        if !key.trim().is_empty() {
            let prompt = format!(
                "Find up to 3 real places matching \"{query}\" near coordinates ({origin_lat:.5}, {origin_lon:.5}). \
                 Return ONLY valid JSON array of objects with keys: name, lat, lon, address, category, open_now (bool|null), rating (number|null)."
            );
            let url = format!(
                "https://generativelanguage.googleapis.com/v1beta/models/gemini-3-flash-preview:generateContent?key={}",
                key.trim()
            );
            let body = json!({
                "contents": [{ "parts": [{ "text": prompt }] }],
                "tools": [{ "google_search": {} }],
                "generationConfig": { "temperature": 0.1 }
            });
            let gem_client = reqwest::Client::builder()
                .timeout(Duration::from_secs(6))
                .build()
                .unwrap_or_else(|_| client.clone());
            if let Ok(resp) = gem_client.post(&url).json(&body).send().await {
                if resp.status().is_success() {
                    if let Ok(v) = resp.json::<Value>().await {
                        let raw = v["candidates"][0]["content"]["parts"][0]["text"]
                            .as_str()
                            .unwrap_or("");
                        let cleaned = raw
                            .trim()
                            .trim_start_matches("```json")
                            .trim_start_matches("```")
                            .trim_end_matches("```")
                            .trim();
                        if let Ok(arr) = serde_json::from_str::<Vec<Value>>(cleaned) {
                            let mut stops = Vec::new();
                            for item in arr {
                                let name = item["name"].as_str().unwrap_or(query).to_string();
                                let lat = item["lat"].as_f64().unwrap_or(0.0);
                                let lon = item["lon"].as_f64().unwrap_or(0.0);
                                if lat == 0.0 && lon == 0.0 {
                                    continue;
                                }
                                stops.push(GeoStop {
                                    name,
                                    lat,
                                    lon,
                                    address: item["address"].as_str().unwrap_or("").to_string(),
                                    category: item["category"]
                                        .as_str()
                                        .unwrap_or("place")
                                        .to_string(),
                                    open_now: item["open_now"].as_bool(),
                                    rating: item["rating"].as_f64(),
                                    distance_km: haversine_km(origin_lat, origin_lon, lat, lon),
                                });
                            }
                            let combined = merge_and_rank_stops(vec![stops, hybrid], 50.0, 8);
                            if !combined.is_empty() {
                                let (w, g, a) =
                                    deep_links(combined[0].lat, combined[0].lon, &combined[0].name);
                                let res = GeoResolution {
                                    ok: true,
                                    query: query.to_string(),
                                    origin_lat,
                                    origin_lon,
                                    stops: combined,
                                    waze_url: Some(w),
                                    google_maps_url: Some(g),
                                    apple_maps_url: Some(a),
                                    source: "gemini_grounding".into(),
                                };
                                set_last_resolution(&res);
                                return res;
                            }
                            return GeoResolution {
                                ok: false,
                                query: query.to_string(),
                                origin_lat,
                                origin_lon,
                                stops: Vec::new(),
                                waze_url: None,
                                google_maps_url: None,
                                apple_maps_url: None,
                                source: "none".into(),
                            };
                        }
                    }
                }
            }
        }
    }

    if !hybrid.is_empty() {
        let (w, g, a) = deep_links(hybrid[0].lat, hybrid[0].lon, &hybrid[0].name);
        let res = GeoResolution {
            ok: true,
            query: query.to_string(),
            origin_lat,
            origin_lon,
            stops: hybrid,
            waze_url: Some(w),
            google_maps_url: Some(g),
            apple_maps_url: Some(a),
            source: "osm_hybrid".into(),
        };
        set_last_resolution(&res);
        return res;
    }

    let overpass_fallback = resolve_overpass(&client, &norm, origin_lat, origin_lon).await;
    if !overpass_fallback.is_empty() {
        let (w, g, a) = deep_links(
            overpass_fallback[0].lat,
            overpass_fallback[0].lon,
            &overpass_fallback[0].name,
        );
        let res = GeoResolution {
            ok: true,
            query: query.to_string(),
            origin_lat,
            origin_lon,
            stops: overpass_fallback,
            waze_url: Some(w),
            google_maps_url: Some(g),
            apple_maps_url: Some(a),
            source: "osm_overpass".into(),
        };
        set_last_resolution(&res);
        return res;
    }

    GeoResolution {
        ok: false,
        query: query.to_string(),
        origin_lat,
        origin_lon,
        stops: Vec::new(),
        waze_url: None,
        google_maps_url: None,
        apple_maps_url: None,
        source: "none".into(),
    }
}

/// Bus listener for `geo_find` publish events.
pub async fn run_geo_finder(bb: Arc<Blackboard>, loc: SharedLocation) {
    let mut rx = bb.subscribe();
    while let Ok(ev) = rx.recv().await {
        if ev.topic() != Some(BusTopic::GeoFind) {
            continue;
        }
        let ButtersauceEvent::Publish { payload, .. } = ev else {
            continue;
        };
        let query = payload
            .get("query")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if query.is_empty() {
            continue;
        }
        let origin = {
            let guard = loc.read().await;
            location::fresh_origin_from_fix(guard.as_ref(), location::fresh_secs())
        };
        let Some(origin) = origin else {
            bb.emit(ButtersauceEvent::publish_topic(
                BusTopic::GeoFinderResult,
                json!({
                    "ok": false,
                    "query": query,
                    "error": "a fresh GPS fix is required for nearby place lookup"
                }),
                Some("geo".into()),
            ))
            .await;
            continue;
        };
        let res = resolve_place(&query, origin.lat, origin.lon).await;
        emit_geo_map_result(&bb, &res).await;
        bb.emit(ButtersauceEvent::publish_topic(
            BusTopic::GeoFinderResult,
            serde_json::to_value(&res).unwrap_or_else(|_| json!({"ok": false})),
            Some("geo".into()),
        ))
        .await;
    }
}

/// Deterministic `open_now` formatter (`GEO-07`): never claim open/closed when `open_now` is `None`.
pub fn format_open_now(open_now: Option<bool>) -> &'static str {
    match open_now {
        Some(true) => "open",
        Some(false) => "closed",
        None => "hours unknown (—)",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn geo_find_returns_error_without_a_fresh_fix() {
        let bb = Arc::new(Blackboard::new(std::env::temp_dir().join(format!(
            "buttersauce-geo-test-{}.sock",
            uuid::Uuid::new_v4()
        ))));
        let mut events = bb.subscribe();
        let worker = tokio::spawn(run_geo_finder(Arc::clone(&bb), location::shared_empty()));
        tokio::task::yield_now().await;
        bb.emit(ButtersauceEvent::publish_topic(
            BusTopic::GeoFind,
            json!({"query": "coffee"}),
            Some("geo-test".into()),
        ))
        .await;

        let result = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                if let ButtersauceEvent::Publish { kind, payload, .. } =
                    events.recv().await.unwrap()
                {
                    if BusTopic::parse(&kind) == Some(BusTopic::GeoFinderResult) {
                        break payload;
                    }
                }
            }
        })
        .await
        .expect("geo finder did not return a result");
        worker.abort();
        assert_eq!(result["ok"], false);
        assert_eq!(
            result["error"],
            "a fresh GPS fix is required for nearby place lookup"
        );
    }

    #[test]
    fn normalize_geo_query_maps_generic_nearby_food_queries() {
        assert_eq!(normalize_geo_query(""), "restaurant");
        assert_eq!(normalize_geo_query("nearby places"), "restaurant");
        assert_eq!(normalize_geo_query("Hungry"), "restaurant");
        assert_eq!(normalize_geo_query("coffee shop"), "cafe");
        assert_eq!(normalize_geo_query("coffee"), "cafe");
        assert_eq!(normalize_geo_query("drugstore"), "pharmacy");
        assert_eq!(normalize_geo_query("grocery store"), "supermarket");
        assert_eq!(normalize_geo_query("pharmacy"), "pharmacy");
        assert_eq!(normalize_geo_query("print shop"), "copyshop");
        assert_eq!(
            normalize_geo_query("Hey Edan, find the nearest print shop."),
            "copyshop"
        );
        assert_eq!(normalize_geo_query("copisteria vicino"), "copyshop");
        assert_eq!(osm_category_tag("copyshop"), Some(("shop", "copyshop")));
        assert_eq!(
            osm_overpass_filter("copyshop"),
            Some(r#"[shop~"^(copyshop|printer)$"]"#)
        );
    }

    #[test]
    fn parse_photon_stops_filters_distant_features_and_sorts_closest_first() {
        let sample = json!({
            "type": "FeatureCollection",
            "features": [
                {
                    "type": "Feature",
                    "geometry": { "type": "Point", "coordinates": [14.7900, 41.1350] },
                    "properties": { "name": "Farther Cafe", "street": "Corso Garibaldi", "city": "Benevento", "osm_key": "amenity", "osm_value": "cafe" }
                },
                {
                    "type": "Feature",
                    "geometry": { "type": "Point", "coordinates": [-78.0215, 20.8124] },
                    "properties": { "name": "Cuba Cafe", "city": "Santa Cruz", "osm_key": "amenity", "osm_value": "cafe" }
                },
                {
                    "type": "Feature",
                    "geometry": { "type": "Point", "coordinates": [14.7750, 41.0840] },
                    "properties": { "name": "Closer Bar", "street": "Via Roma", "city": "Benevento", "osm_key": "amenity", "osm_value": "bar" }
                }
            ]
        });
        let stops = parse_photon_stops(&sample, "cafe", 41.081911, 14.772768, 30.0);
        assert_eq!(stops.len(), 2);
        assert_eq!(stops[0].name, "Closer Bar");
        assert_eq!(stops[1].name, "Farther Cafe");
        assert!(stops[0].distance_km < stops[1].distance_km);
    }

    #[test]
    fn parse_photon_stops_drops_unnamed_street_labels() {
        let sample = json!({
            "type": "FeatureCollection",
            "features": [
                {
                    "type": "Feature",
                    "geometry": { "type": "Point", "coordinates": [14.7750, 41.0840] },
                    "properties": { "street": "Corso Garibaldi", "city": "San Marco dei Cavoti", "osm_value": "copyshop", "type": "street" }
                },
                {
                    "type": "Feature",
                    "geometry": { "type": "Point", "coordinates": [14.7760, 41.0850] },
                    "properties": { "name": "Via Papa Giovanni XXIII", "street": "Via Papa Giovanni XXIII", "city": "San Marco dei Cavoti", "osm_value": "copyshop" }
                },
                {
                    "type": "Feature",
                    "geometry": { "type": "Point", "coordinates": [14.7770, 41.0860] },
                    "properties": { "name": "Tipografia Centrale", "street": "Via Roma", "city": "Benevento", "osm_key": "shop", "osm_value": "copyshop", "type": "house" }
                }
            ]
        });
        let stops = parse_photon_stops(&sample, "copyshop", 41.081911, 14.772768, 30.0);
        assert_eq!(stops.len(), 1);
        assert_eq!(stops[0].name, "Tipografia Centrale");
    }

    #[test]
    fn parse_photon_stops_drops_creeks_and_keeps_named_shops() {
        let sample = json!({
            "type": "FeatureCollection",
            "features": [
                {
                    "type": "Feature",
                    "geometry": { "type": "Point", "coordinates": [14.7750, 41.0840] },
                    "properties": { "name": "Laundry Cove", "osm_key": "natural", "osm_value": "bay", "type": "other" }
                },
                {
                    "type": "Feature",
                    "geometry": { "type": "Point", "coordinates": [14.7760, 41.0850] },
                    "properties": { "name": "Laundry Creek", "osm_key": "waterway", "osm_value": "stream", "type": "other" }
                },
                {
                    "type": "Feature",
                    "geometry": { "type": "Point", "coordinates": [14.7770, 41.0860] },
                    "properties": { "name": "Lavanderia Centrale", "street": "Via Roma", "city": "Benevento", "osm_key": "shop", "osm_value": "laundry", "type": "house" }
                }
            ]
        });
        let stops = parse_photon_stops(&sample, "laundry", 41.081911, 14.772768, 30.0);
        assert_eq!(stops.len(), 1);
        assert_eq!(stops[0].name, "Lavanderia Centrale");
    }

    #[test]
    fn haversine_and_deep_links_produce_valid_navigation_urls() {
        let km = haversine_km(41.0819, 14.7728, 41.1308, 14.7754);
        assert!(km > 4.0 && km < 7.0, "unexpected haversine km={km}");
        let (waze, gmaps, amaps) = deep_links(41.1308, 14.7754, "Da Claudio");
        assert!(waze.starts_with("https://waze.com/ul?ll=41.130800,14.775400"));
        assert!(gmaps.starts_with("https://www.google.com/maps/dir/?api=1&destination="));
        assert!(amaps.contains("Da+Claudio"));
    }

    #[test]
    fn normalize_geo_query_handles_fuel_asr_mishears_and_radius_phrases() {
        assert_eq!(normalize_geo_query("Find a closer gas station"), "fuel");
        assert_eq!(
            normalize_geo_query("closer guest stations within a smaller radius"),
            "fuel"
        );
        assert_eq!(normalize_geo_query("benzinaio vicino"), "fuel");
        assert_eq!(
            normalize_geo_query("Find the nearest DHL service point"),
            "dhl"
        );
        assert_eq!(
            normalize_geo_query("Open your GPS and find nearby place"),
            "restaurant"
        );
        assert_eq!(osm_overpass_filter("fuel"), Some(r#"[amenity="fuel"]"#));
        assert_eq!(osm_category_tag("fuel"), Some(("amenity", "fuel")));
        assert_eq!(osm_category_tag("pharmacy"), Some(("amenity", "pharmacy")));
        assert_eq!(osm_category_tag("dhl"), None);
        assert_eq!(normalize_geo_query("find the nearest bakery"), "bakery");
        assert_eq!(normalize_geo_query("hardware store"), "hardware");
        assert_eq!(normalize_geo_query("veterinary clinic"), "veterinary");
        assert_eq!(osm_category_tag("florist"), Some(("shop", "florist")));
        assert_eq!(osm_overpass_filter("museum"), Some(r#"[tourism="museum"]"#));
    }

    #[test]
    fn parse_overpass_stops_sorts_closest_and_deduplicates_near_pins() {
        let sample = json!({
            "elements": [
                {
                    "type": "node",
                    "lat": 41.1300,
                    "lon": 14.7800,
                    "tags": { "name": "Q8", "amenity": "fuel", "addr:street": "Via Napoli" }
                },
                {
                    "type": "way",
                    "center": { "lat": 41.0845, "lon": 14.7735 },
                    "tags": { "name": "ENI Station", "amenity": "fuel", "addr:street": "SS Appia", "addr:city": "San Nicola" }
                },
                {
                    "type": "node",
                    "lat": 41.0846,
                    "lon": 14.7736,
                    "tags": { "name": "ENI Station", "amenity": "fuel" }
                },
                {
                    "type": "node",
                    "lat": 41.5000,
                    "lon": 15.2000,
                    "tags": { "name": "Too Far", "amenity": "fuel" }
                }
            ]
        });
        let stops = parse_overpass_stops(&sample, "fuel", 41.081911, 14.772768, 15.0);
        assert_eq!(stops.len(), 2);
        assert_eq!(stops[0].name, "ENI Station");
        assert!(stops[0].distance_km < 1.0);
        assert_eq!(stops[1].name, "Q8");
    }

    #[test]
    fn last_resolution_cache_roundtrips_verified_stops() {
        let res = GeoResolution {
            ok: true,
            query: "fuel".into(),
            origin_lat: 41.0819,
            origin_lon: 14.7728,
            stops: vec![GeoStop {
                name: "Test Fuel".into(),
                lat: 41.085,
                lon: 14.774,
                address: "Via Roma 1".into(),
                category: "fuel".into(),
                open_now: None,
                rating: None,
                distance_km: 0.4,
            }],
            waze_url: None,
            google_maps_url: None,
            apple_maps_url: None,
            source: "osm_overpass".into(),
        };
        set_last_resolution(&res);
        let cached = last_resolution().expect("cached geo resolution");
        assert_eq!(cached.stops[0].name, "Test Fuel");
    }
}
