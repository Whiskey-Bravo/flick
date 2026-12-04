//! Unit and currency conversion questions: parsing and the conversion table.

use super::number::parse_number;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Length,
    Mass,
    Temperature,
    Volume,
    Area,
    Speed,
    Data,
    Duration,
    Energy,
    Power,
    Pressure,
}

/// `base = (x + offset) * factor`; the base unit of each kind is m, kg, degree Celsius,
/// l, m2, m/s, byte, s, joule, watt and pascal.
#[derive(Debug, PartialEq)]
pub struct Unit {
    pub name: &'static str,
    pub symbol: &'static str,
    pub kind: Kind,
    /// Lowercase spellings accepted in input (singular and plural names, symbols).
    /// Spellings whose case matters (`Mm`, `Mb`) are in [`CASED`].
    pub aliases: &'static [&'static str],
    factor: f64,
    offset: f64,
}

const fn u(
    name: &'static str,
    symbol: &'static str,
    kind: Kind,
    aliases: &'static [&'static str],
    factor: f64,
) -> Unit {
    Unit { name, symbol, kind, aliases, factor, offset: 0.0 }
}

use Kind::*;

static UNITS: &[Unit] = &[
    // length
    u("nanometer", "nm", Length, &["nm", "nanometer", "nanometers", "nanometre", "nanometres"], 1e-9),
    u("micrometer", "µm", Length, &["µm", "μm", "um", "micrometer", "micrometers", "micrometre", "micrometres", "micron", "microns"], 1e-6),
    u("millimeter", "mm", Length, &["mm", "millimeter", "millimeters", "millimetre", "millimetres"], 0.001),
    u("centimeter", "cm", Length, &["cm", "centimeter", "centimeters", "centimetre", "centimetres"], 0.01),
    u("decimeter", "dm", Length, &["dm", "decimeter", "decimeters", "decimetre", "decimetres"], 0.1),
    u("meter", "m", Length, &["m", "meter", "meters", "metre", "metres"], 1.0),
    u("kilometer", "km", Length, &["km", "kilometer", "kilometers", "kilometre", "kilometres"], 1000.0),
    u("megameter", "Mm", Length, &["megameter", "megameters", "megametre", "megametres"], 1e6),
    u("astronomical unit", "au", Length, &["au", "astronomical unit", "astronomical units"], 149_597_870_700.0),
    u("light-year", "ly", Length, &["ly", "light-year", "light-years", "light year", "light years", "lightyear", "lightyears"], 9_460_730_472_580_800.0),
    u("inch", "in", Length, &["in", "inch", "inches"], 0.0254),
    u("foot", "ft", Length, &["ft", "foot", "feet"], 0.3048),
    u("yard", "yd", Length, &["yd", "yard", "yards"], 0.9144),
    u("mile", "mi", Length, &["mi", "mile", "miles"], 1609.344),
    u("nautical mile", "nmi", Length, &["nmi", "nautical mile", "nautical miles"], 1852.0),
    // mass
    u("microgram", "µg", Mass, &["µg", "μg", "ug", "mcg", "microgram", "micrograms"], 1e-9),
    u("milligram", "mg", Mass, &["mg", "milligram", "milligrams"], 1e-6),
    u("gram", "g", Mass, &["g", "gram", "grams", "gramme", "grammes"], 0.001),
    u("kilogram", "kg", Mass, &["kg", "kilogram", "kilograms", "kilo", "kilos"], 1.0),
    u("tonne", "t", Mass, &["t", "tonne", "tonnes", "metric ton", "metric tons"], 1000.0),
    u("ounce", "oz", Mass, &["oz", "ounce", "ounces"], 0.028349523125),
    u("pound", "lb", Mass, &["lb", "lbs", "pound", "pounds"], 0.45359237),
    u("stone", "st", Mass, &["st", "stone", "stones"], 6.35029318),
    // temperature
    Unit {
        name: "degree Celsius",
        symbol: "°C",
        kind: Temperature,
        aliases: &["c", "°c", "celsius", "degree celsius", "degrees celsius"],
        factor: 1.0,
        offset: 0.0,
    },
    Unit {
        name: "degree Fahrenheit",
        symbol: "°F",
        kind: Temperature,
        aliases: &["f", "°f", "fahrenheit", "degree fahrenheit", "degrees fahrenheit"],
        factor: 5.0 / 9.0,
        offset: -32.0,
    },
    Unit {
        name: "kelvin",
        symbol: "K",
        kind: Temperature,
        aliases: &["k", "kelvin", "kelvins"],
        factor: 1.0,
        offset: -273.15,
    },
    // volume
    u("milliliter", "ml", Volume, &["ml", "milliliter", "milliliters", "millilitre", "millilitres"], 0.001),
    u("liter", "l", Volume, &["l", "liter", "liters", "litre", "litres"], 1.0),
    u("centiliter", "cl", Volume, &["cl", "centiliter", "centiliters", "centilitre", "centilitres"], 0.01),
    u("deciliter", "dl", Volume, &["dl", "deciliter", "deciliters", "decilitre", "decilitres"], 0.1),
    u("hectoliter", "hl", Volume, &["hl", "hectoliter", "hectoliters", "hectolitre", "hectolitres"], 100.0),
    u("cubic millimeter", "mm³", Volume, &["mm3", "mm³", "cubic millimeter", "cubic millimeters", "cubic millimetre", "cubic millimetres"], 1e-6),
    u("cubic centimeter", "cm³", Volume, &["cm3", "cm³", "ccm", "cc", "cubic centimeter", "cubic centimeters", "cubic centimetre", "cubic centimetres"], 0.001),
    u("cubic decimeter", "dm³", Volume, &["dm3", "dm³", "cubic decimeter", "cubic decimeters", "cubic decimetre", "cubic decimetres"], 1.0),
    u("cubic meter", "m³", Volume, &["m3", "m³", "cbm", "cubic meter", "cubic meters", "cubic metre", "cubic metres"], 1000.0),
    u("cubic kilometer", "km³", Volume, &["km3", "km³", "cubic kilometer", "cubic kilometers", "cubic kilometre", "cubic kilometres"], 1e12),
    u("cubic inch", "in³", Volume, &["in3", "in³", "cu in", "cubic inch", "cubic inches"], 0.016387064),
    u("cubic foot", "ft³", Volume, &["ft3", "ft³", "cu ft", "cubic foot", "cubic feet"], 28.316846592),
    u("cubic yard", "yd³", Volume, &["yd3", "yd³", "cu yd", "cubic yard", "cubic yards"], 764.554857984),
    u("cubic mile", "mi³", Volume, &["mi3", "mi³", "cu mi", "cubic mile", "cubic miles"], 4_168_181_825_440.579_6),
    u("gallon", "gal", Volume, &["gal", "gallon", "gallons"], 3.785411784),
    u("quart", "qt", Volume, &["qt", "quart", "quarts"], 0.946352946),
    u("pint", "pt", Volume, &["pt", "pint", "pints"], 0.473176473),
    u("cup", "cup", Volume, &["cup", "cups"], 0.2365882365),
    u("fluid ounce", "fl oz", Volume, &["fl oz", "floz", "fluid ounce", "fluid ounces"], 0.0295735295625),
    u("tablespoon", "tbsp", Volume, &["tbsp", "tablespoon", "tablespoons"], 0.01478676478125),
    u("teaspoon", "tsp", Volume, &["tsp", "teaspoon", "teaspoons"], 0.00492892159375),
    u("barrel", "bbl", Volume, &["bbl", "barrel", "barrels"], 158.987294928),
    // area
    u("square millimeter", "mm²", Area, &["mm2", "mm²", "square millimeter", "square millimeters", "square millimetre", "square millimetres"], 1e-6),
    u("square decimeter", "dm²", Area, &["dm2", "dm²", "square decimeter", "square decimeters", "square decimetre", "square decimetres"], 0.01),
    u("square centimeter", "cm²", Area, &["cm2", "cm²", "square centimeter", "square centimeters", "square centimetre", "square centimetres"], 1e-4),
    u("square inch", "in²", Area, &["in2", "in²", "sq in", "square inch", "square inches"], 0.00064516),
    u("square meter", "m²", Area, &["m2", "m²", "sqm", "square meter", "square meters", "square metre", "square metres"], 1.0),
    u("square kilometer", "km²", Area, &["km2", "km²", "sqkm", "square kilometer", "square kilometers", "square kilometre", "square kilometres"], 1e6),
    u("hectare", "ha", Area, &["ha", "hectare", "hectares"], 1e4),
    u("acre", "ac", Area, &["acre", "acres", "ac"], 4046.8564224),
    u("square foot", "ft²", Area, &["ft2", "ft²", "sqft", "square foot", "square feet"], 0.09290304),
    u("square yard", "yd²", Area, &["yd2", "yd²", "sq yd", "square yard", "square yards"], 0.83612736),
    u("square mile", "mi²", Area, &["mi2", "mi²", "sq mi", "square mile", "square miles"], 2_589_988.110336),
    // speed
    u("meter per second", "m/s", Speed, &["m/s", "mps", "meter per second", "meters per second"], 1.0),
    u("kilometer per hour", "km/h", Speed, &["km/h", "kmh", "kph", "kmph", "kilometer per hour", "kilometers per hour"], 1.0 / 3.6),
    u("mile per hour", "mph", Speed, &["mph", "mi/h", "mile per hour", "miles per hour"], 0.44704),
    u("foot per second", "ft/s", Speed, &["ft/s", "fps", "foot per second", "feet per second"], 0.3048),
    u("knot", "kn", Speed, &["kn", "kt", "knot", "knots"], 1852.0 / 3600.0),
    // data (b means byte; `Mb`, `Gb`, `Tb` with that case are bits, see CASED)
    u("bit", "bit", Data, &["bit", "bits"], 0.125),
    u("kilobit", "kbit", Data, &["kbit", "kilobit", "kilobits"], 125.0),
    u("megabit", "Mbit", Data, &["mbit", "megabit", "megabits"], 125e3),
    u("gigabit", "Gbit", Data, &["gbit", "gigabit", "gigabits"], 125e6),
    u("terabit", "Tbit", Data, &["tbit", "terabit", "terabits"], 125e9),
    u("byte", "B", Data, &["b", "byte", "bytes"], 1.0),
    u("kilobyte", "kB", Data, &["kb", "kilobyte", "kilobytes"], 1e3),
    u("megabyte", "MB", Data, &["mb", "megabyte", "megabytes"], 1e6),
    u("gigabyte", "GB", Data, &["gb", "gigabyte", "gigabytes"], 1e9),
    u("terabyte", "TB", Data, &["tb", "terabyte", "terabytes"], 1e12),
    u("petabyte", "PB", Data, &["pb", "petabyte", "petabytes"], 1e15),
    u("kibibyte", "KiB", Data, &["kib", "kibibyte", "kibibytes"], 1024.0),
    u("mebibyte", "MiB", Data, &["mib", "mebibyte", "mebibytes"], 1048576.0),
    u("gibibyte", "GiB", Data, &["gib", "gibibyte", "gibibytes"], 1073741824.0),
    u("tebibyte", "TiB", Data, &["tib", "tebibyte", "tebibytes"], 1099511627776.0),
    u("pebibyte", "PiB", Data, &["pib", "pebibyte", "pebibytes"], 1125899906842624.0),
    // durations
    u("millisecond", "ms", Duration, &["ms", "millisecond", "milliseconds"], 0.001),
    u("second", "s", Duration, &["s", "sec", "secs", "second", "seconds"], 1.0),
    u("minute", "min", Duration, &["min", "mins", "minute", "minutes"], 60.0),
    u("hour", "h", Duration, &["h", "hr", "hrs", "hour", "hours"], 3600.0),
    u("day", "d", Duration, &["d", "day", "days"], 86400.0),
    u("week", "wk", Duration, &["wk", "week", "weeks"], 604800.0),
    // an average month and year (365.25 days)
    u("month", "mo", Duration, &["mo", "month", "months"], 2_629_800.0),
    u("year", "yr", Duration, &["yr", "yrs", "year", "years"], 31_557_600.0),
    // energy
    u("joule", "J", Energy, &["j", "joule", "joules"], 1.0),
    u("kilojoule", "kJ", Energy, &["kj", "kilojoule", "kilojoules"], 1e3),
    u("calorie", "cal", Energy, &["cal", "calorie", "calories"], 4.184),
    u("kilocalorie", "kcal", Energy, &["kcal", "kilocalorie", "kilocalories"], 4184.0),
    u("watt hour", "Wh", Energy, &["wh", "watt hour", "watt hours"], 3600.0),
    u("kilowatt hour", "kWh", Energy, &["kwh", "kilowatt hour", "kilowatt hours"], 3.6e6),
    // power
    u("watt", "W", Power, &["w", "watt", "watts"], 1.0),
    u("kilowatt", "kW", Power, &["kw", "kilowatt", "kilowatts"], 1e3),
    u("horsepower", "hp", Power, &["hp", "horsepower"], 745.699_871_582_270_2),
    u("metric horsepower", "PS", Power, &["ps", "metric horsepower"], 735.49875),
    // pressure
    u("pascal", "Pa", Pressure, &["pa", "pascal", "pascals"], 1.0),
    u("hectopascal", "hPa", Pressure, &["hpa", "hectopascal", "hectopascals"], 100.0),
    u("kilopascal", "kPa", Pressure, &["kpa", "kilopascal", "kilopascals"], 1e3),
    u("millibar", "mbar", Pressure, &["mbar", "millibar", "millibars"], 100.0),
    u("bar", "bar", Pressure, &["bar", "bars"], 1e5),
    u("pound per square inch", "psi", Pressure, &["psi"], 6894.757293168),
    u("atmosphere", "atm", Pressure, &["atm", "atmosphere", "atmospheres"], 101_325.0),
];

/// Spellings whose case matters, looked up before the lowercase aliases:
/// `Mm` is a megameter while `mm` and `MM` are millimeters; `Mb` is a megabit
/// while `MB` and `mb` are megabytes.
static CASED: &[(&str, &str)] = &[("Mm", "megameter"), ("Mb", "megabit"), ("Gb", "gigabit"), ("Tb", "terabit")];

/// EUR plus the codes in the ECB daily reference-rate file. BGN left it when
/// Bulgaria took the euro (1 January 2026).
pub const CURRENCIES: &[&str] = &[
    "EUR", "USD", "JPY", "CZK", "DKK", "GBP", "HUF", "PLN", "RON", "SEK", "CHF", "ISK",
    "NOK", "TRY", "AUD", "BRL", "CAD", "CNY", "HKD", "IDR", "ILS", "INR", "KRW", "MXN", "MYR",
    "NZD", "PHP", "SGD", "THB", "ZAR",
];

#[derive(Debug)]
pub enum Ask {
    Unit { amount: f64, from: &'static Unit, to: &'static Unit },
    /// Uppercase ISO codes; `to: None` means the home currency.
    Money { amount: f64, from: String, to: Option<String> },
}

fn find_unit(s: &str) -> Option<&'static Unit> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Some((_, name)) = CASED.iter().find(|(spelling, _)| *spelling == s) {
        return UNITS.iter().find(|u| u.name == *name);
    }
    let lower = s.to_lowercase();
    UNITS.iter().find(|u| u.aliases.contains(&lower.as_str()))
}

fn symbol_code(c: char) -> Option<&'static str> {
    match c {
        '$' => Some("USD"),
        '€' => Some("EUR"),
        '£' => Some("GBP"),
        '¥' => Some("JPY"),
        _ => None,
    }
}

fn currency_code(s: &str) -> Option<String> {
    let s = s.trim();
    let mut chars = s.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        if let Some(code) = symbol_code(c) {
            return Some(code.into());
        }
    }
    let up = s.to_uppercase();
    CURRENCIES.contains(&up.as_str()).then_some(up)
}

/// Splits `20 usd`, `5km`, `$20`, `20$` into the amount, the remaining unit text
/// and a currency implied by a symbol. `group` is the locale's thousands separator.
fn split_quantity(s: &str, group: char) -> Option<(f64, String, Option<&'static str>)> {
    let s = s.trim();
    let first = s.chars().next()?;
    let last = s.chars().last()?;
    let (amount, rest, sym) = if let Some(code) = symbol_code(first) {
        (parse_number(&s[first.len_utf8()..], group)?, String::new(), Some(code))
    } else if let Some(code) = symbol_code(last) {
        (parse_number(&s[..s.len() - last.len_utf8()], group)?, String::new(), Some(code))
    } else {
        let end = s
            .char_indices()
            .find(|&(i, c)| {
                !(c.is_ascii_digit() || c == ',' || c == '.' || (i == 0 && (c == '-' || c == '+')))
            })
            .map_or(s.len(), |(i, _)| i);
        (parse_number(&s[..end], group)?, s[end..].trim().to_string(), None)
    };
    amount.is_finite().then_some((amount, rest, sym))
}

fn ask_between(left: &str, right: &str, group: char) -> Option<Ask> {
    let (amount, unit_text, sym) = split_quantity(left, group)?;
    if sym.is_none() {
        if let (Some(from), Some(to)) = (find_unit(&unit_text), find_unit(right)) {
            return Some(Ask::Unit { amount, from, to });
        }
    }
    let from = match sym {
        Some(code) => code.to_string(),
        None => currency_code(&unit_text)?,
    };
    Some(Ask::Money { amount, from, to: Some(currency_code(right)?) })
}

/// Recognises `<n> <unit> in|to <unit>`, the same with currencies, and a bare
/// `<n> <currency>` (converted to the home currency). `<n> in <unit>` is not an
/// answer: `in` is the separator there, so there is no source unit. `group` is
/// the locale's thousands separator (see [`parse_number`]).
pub fn parse_conversion(text: &str, group: char) -> Option<Ask> {
    // Case is kept for the units: `Mm` is not `mm` (see [`CASED`]).
    let text = text.trim();
    let tokens: Vec<&str> = text.split_whitespace().collect();
    for (i, t) in tokens.iter().enumerate() {
        if t.eq_ignore_ascii_case("in") || t.eq_ignore_ascii_case("to") {
            let (left, right) = (tokens[..i].join(" "), tokens[i + 1..].join(" "));
            if let Some(ask) = ask_between(&left, &right, group) {
                return Some(ask);
            }
        }
    }
    let (amount, unit_text, sym) = split_quantity(text, group)?;
    let from = match sym {
        Some(code) => code.to_string(),
        None => currency_code(&unit_text)?,
    };
    Some(Ask::Money { amount, from, to: None })
}

/// None for different kinds or a non-finite result.
pub fn convert(amount: f64, from: &Unit, to: &Unit) -> Option<f64> {
    if from.kind != to.kind {
        return None;
    }
    let base = (amount + from.offset) * from.factor;
    let out = base / to.factor - to.offset;
    out.is_finite().then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ans(s: &str) -> Option<f64> {
        match parse_conversion(s, ',') {
            Some(Ask::Unit { amount, from, to }) => convert(amount, from, to),
            _ => None,
        }
    }

    fn m(s: &str) -> Option<(f64, String, Option<String>)> {
        match parse_conversion(s, ',') {
            Some(Ask::Money { amount, from, to }) => Some((amount, from, to)),
            _ => None,
        }
    }

    #[test]
    fn units_convert() {
        assert!((ans("5 km in miles").unwrap() - 3.10685596).abs() < 1e-6);
        assert!((ans("72 f in c").unwrap() - 22.2222222).abs() < 1e-6);
        assert_eq!(ans("2 gb in mb"), Some(2000.0));
        assert_eq!(ans("1 gib to mib"), Some(1024.0));
        assert!((ans("5,5 km in m").unwrap() - 5500.0).abs() < 1e-9);
        assert!((ans("10 in in cm").unwrap() - 25.4).abs() < 1e-9);
        assert_eq!(ans("5 kg in km"), None);
    }

    #[test]
    fn unit_forms_and_edges() {
        assert!((ans("5km in m").unwrap() - 5000.0).abs() < 1e-9);
        assert!((ans("100 C to F").unwrap() - 212.0).abs() < 1e-9);
        assert!((ans("0 c in k").unwrap() - 273.15).abs() < 1e-9);
        assert!((ans("-300 c in k").unwrap() - -26.85).abs() < 1e-9);
        assert!((ans("1 gal to floz").unwrap() - 128.0).abs() < 1e-6);
        assert!((ans("36 kmh in m/s").unwrap() - 10.0).abs() < 1e-9);
        assert!((ans("1 ha in m2").unwrap() - 10000.0).abs() < 1e-9);
        assert!((ans("1 week in days").unwrap() - 7.0).abs() < 1e-9);
        assert_eq!(ans("5 in cm"), None); // `in` is the separator: no source unit
        assert_eq!(ans("5 km in km"), Some(5.0));
        assert_eq!(ans(&format!("{} km in mm", "9".repeat(320))), None);
    }

    #[test]
    fn cubic_and_metric_volumes() {
        let near = |s: &str, want: f64| {
            let got = ans(s).unwrap_or_else(|| panic!("{s}: no answer"));
            assert!((got - want).abs() < 1e-9 * want.abs().max(1.0), "{s}: {got} not {want}");
        };
        near("1000 cm³ to l", 1.0);
        near("1000 cm3 in l", 1.0);
        near("500 ccm in l", 0.5);
        near("250 cc in ml", 250.0);
        near("1 m³ in l", 1000.0);
        near("2 m3 to cm3", 2_000_000.0);
        near("1 dm³ in l", 1.0);
        near("1000 mm³ in ml", 1.0);
        near("1 l in cm³", 1000.0);
        near("5 dl in ml", 500.0);
        near("33 cl in l", 0.33);
        near("1 hl in l", 100.0);
        near("1 ft³ in l", 28.316846592);
        near("1 in3 in cm3", 16.387064);
        near("5cm³ in ml", 5.0);
        // Square units next to the cubic ones.
        near("10000 cm² in m²", 1.0);
        near("100 mm2 in cm2", 1.0);
        near("1 in² in cm²", 6.4516);
        // Different kinds still don't mix.
        assert_eq!(ans("1 m³ in m²"), None);
    }

    #[test]
    fn case_tells_some_symbols_apart() {
        let near = |s: &str, want: f64| {
            let got = ans(s).unwrap_or_else(|| panic!("{s}: no answer"));
            assert!((got - want).abs() < 1e-9 * want.abs().max(1.0), "{s}: {got} not {want}");
        };
        near("1 Mm in km", 1000.0);
        near("1 mm in km", 0.000001);
        near("1 MM in m", 0.001);
        near("1 Mb in MB", 0.125);
        near("1 MB in Mb", 8.0);
        near("1 mb in kb", 1000.0);
        near("1 Gb in Mb", 1000.0);
        near("5 KM IN MILES", 3.106855961);
    }

    #[test]
    fn more_units() {
        let near = |s: &str, want: f64| {
            let got = ans(s).unwrap_or_else(|| panic!("{s}: no answer"));
            assert!((got - want).abs() < 1e-9 * want.abs().max(1.0), "{s}: {got} not {want}");
        };
        // volume
        near("1 km³ in m³", 1e9);
        near("1 km3 in l", 1e12);
        near("1 yd³ in m³", 0.764554857984);
        near("1 mi³ in km³", 4.168_181_825_440_58);
        near("3 tsp in tbsp", 1.0);
        near("1 tbsp in ml", 14.78676478125);
        near("1 bbl in l", 158.987294928);
        // length
        near("1 µm in mm", 0.001);
        near("1 um in nm", 1000.0);
        near("2 microns in mm", 0.002);
        near("1 dm in cm", 10.0);
        near("1 ly in km", 9.4607304725808e12);
        near("1 au in km", 149597870.7);
        // area
        near("1 dm² in cm²", 100.0);
        near("1 yd2 in ft2", 9.0);
        near("1 sq mi in km²", 2.589988110336);
        // mass
        near("1 mg in µg", 1000.0);
        near("500 mcg in mg", 0.5);
        // speed
        near("1 ft/s in m/s", 0.3048);
        // data
        near("8 bit in b", 1.0);
        near("1 gbit in mbit", 1000.0);
        near("1 pb in tb", 1000.0);
        near("1 pib in tib", 1024.0);
        // time
        near("1 s in ms", 1000.0);
        near("1 year in days", 365.25);
        near("12 months in years", 1.0);
        // energy, power, pressure
        near("1 kcal in kj", 4.184);
        near("1 kwh in kj", 3600.0);
        near("100 cal in j", 418.4);
        near("1 hp in kw", 0.745_699_871_582_270_2);
        near("1 ps in w", 735.49875);
        near("1 bar in psi", 14.503773773020923);
        near("1 atm in hpa", 1013.25);
        near("1 kpa in mbar", 10.0);
        assert_eq!(ans("1 kwh in bar"), None);
    }

    #[test]
    fn money_forms() {
        assert_eq!(m("20 usd in eur"), Some((20.0, "USD".into(), Some("EUR".into()))));
        assert_eq!(m("€15 in gbp"), Some((15.0, "EUR".into(), Some("GBP".into()))));
        assert_eq!(m("$20"), Some((20.0, "USD".into(), None)));
        assert_eq!(m("20 usd"), Some((20.0, "USD".into(), None)));
        assert_eq!(m("20 xyz in eur"), None);
        assert_eq!(m("20 bgn in eur"), None, "the euro since 2026: no ECB rate");
        assert_eq!(m("20$"), Some((20.0, "USD".into(), None)));
        assert_eq!(m("20usd"), Some((20.0, "USD".into(), None)));
        assert_eq!(m("£5"), Some((5.0, "GBP".into(), None)));
        assert_eq!(m("¥100 to eur"), Some((100.0, "JPY".into(), Some("EUR".into()))));
        assert_eq!(m("5,5 EUR to Usd"), Some((5.5, "EUR".into(), Some("USD".into()))));
        assert_eq!(m("20 usd in km"), None);
    }

    #[test]
    fn not_conversions() {
        for s in ["5 in", "in 45 days", "km", "time tokyo", "5", "", "5 in cm", "5 to"] {
            assert!(parse_conversion(s, ',').is_none(), "{s}");
        }
    }

    #[test]
    fn table_is_consistent() {
        for (i, a) in UNITS.iter().enumerate() {
            for b in &UNITS[i + 1..] {
                for al in a.aliases {
                    assert!(!b.aliases.contains(al), "{al} duplicated");
                }
            }
        }
        for c in CURRENCIES {
            assert!(find_unit(&c.to_lowercase()).is_none(), "{c} clashes with a unit");
        }
        for (spelling, name) in CASED {
            assert!(UNITS.iter().any(|u| u.name == *name), "{name} missing");
            assert!(UNITS.iter().any(|u| u.aliases.contains(&spelling.to_lowercase().as_str())), "{spelling} lowercase should mean something else");
        }
        for u in UNITS {
            for al in u.aliases {
                assert_eq!(*al, al.to_lowercase(), "{al} must be lowercase");
            }
        }
    }
}
