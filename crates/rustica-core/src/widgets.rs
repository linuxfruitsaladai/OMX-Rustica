//! Native widgets: weather, stocks and calculations.
//!
//! Widgets are best-effort. A failed lookup never fails the answer; the writer
//! simply receives no widget context for that turn.

use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Widget {
    pub kind: String,
    pub title: String,
    pub data: Value,
}

impl Widget {
    pub fn summary(&self) -> String {
        match self.kind.as_str() {
            "weather" => {
                let location = self
                    .data
                    .get("location")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let current = &self.data["current"];
                let temperature = current
                    .get("temperature")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let unit = current.get("unit").and_then(Value::as_str).unwrap_or("C");
                let condition = current
                    .get("condition")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                let humidity = current.get("humidity").and_then(Value::as_f64);
                let wind = current.get("wind").and_then(Value::as_f64);
                let mut summary =
                    format!("Weather for {location}: {temperature:.1} degrees {unit}, {condition}");
                if let Some(humidity) = humidity {
                    summary.push_str(&format!(", humidity {humidity:.0}%"));
                }
                if let Some(wind) = wind {
                    summary.push_str(&format!(", wind {wind:.1} km/h"));
                }
                if let Some(daily) = self.data.get("daily").and_then(Value::as_array) {
                    if let Some(today) = daily.first() {
                        let max = today.get("max").and_then(Value::as_f64).unwrap_or(0.0);
                        let min = today.get("min").and_then(Value::as_f64).unwrap_or(0.0);
                        summary.push_str(&format!("; today {min:.1} to {max:.1} degrees {unit}"));
                    }
                }
                summary
            }
            "stocks" => {
                let mut lines = Vec::new();
                if let Some(quotes) = self.data.get("quotes").and_then(Value::as_array) {
                    for quote in quotes {
                        let symbol = quote.get("symbol").and_then(Value::as_str).unwrap_or("?");
                        let price = quote.get("price").and_then(Value::as_f64).unwrap_or(0.0);
                        let change = quote.get("change").and_then(Value::as_f64).unwrap_or(0.0);
                        let percent = quote
                            .get("change_percent")
                            .and_then(Value::as_f64)
                            .unwrap_or(0.0);
                        lines.push(format!(
                            "{symbol}: {price:.2} ({change:+.2}, {percent:+.2}%)"
                        ));
                    }
                }
                if lines.is_empty() {
                    "Stock lookup returned no data".into()
                } else {
                    lines.join("; ")
                }
            }
            "calculation" => {
                let expression = self
                    .data
                    .get("expression")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let result = self
                    .data
                    .get("formatted")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                format!("{expression} = {result}")
            }
            _ => self.title.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct WidgetFlags {
    pub weather: bool,
    pub stocks: bool,
    pub calculation: bool,
}

impl WidgetFlags {
    pub fn any(self) -> bool {
        self.weather || self.stocks || self.calculation
    }
}

#[derive(Clone)]
pub struct Widgets {
    http: reqwest::Client,
    enabled: bool,
    weather: bool,
    stocks: bool,
    calculations: bool,
}

impl Widgets {
    pub fn new(config: &crate::config::Config) -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(concat!(
                "rustica/",
                env!("CARGO_PKG_VERSION"),
                " (local answer engine)"
            ))
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(config.widgets.timeout_secs.max(2)))
            .pool_max_idle_per_host(2)
            .build()
            .context("building widget HTTP client")?;
        Ok(Self {
            http,
            enabled: config.widgets.enabled,
            weather: config.widgets.weather,
            stocks: config.widgets.stocks,
            calculations: config.widgets.calculations,
        })
    }

    pub async fn execute(&self, query: &str, flags: WidgetFlags) -> Vec<Widget> {
        if !self.enabled {
            return Vec::new();
        }
        let weather = async {
            if self.weather && flags.weather {
                match weather_widget(&self.http, query).await {
                    Ok(widget) => Some(widget),
                    Err(err) => {
                        tracing::debug!("weather widget skipped: {err:#}");
                        None
                    }
                }
            } else {
                None
            }
        };
        let stocks = async {
            if self.stocks && flags.stocks {
                match stocks_widget(&self.http, query).await {
                    Ok(widget) => Some(widget),
                    Err(err) => {
                        tracing::debug!("stock widget skipped: {err:#}");
                        None
                    }
                }
            } else {
                None
            }
        };
        let calculation = async {
            if self.calculations && flags.calculation {
                match calculation_widget(query) {
                    Ok(widget) => Some(widget),
                    Err(err) => {
                        tracing::debug!("calculation widget skipped: {err:#}");
                        None
                    }
                }
            } else {
                None
            }
        };
        let (weather, stocks, calculation) = tokio::join!(weather, stocks, calculation);
        let mut widgets = Vec::new();
        if let Some(widget) = weather {
            widgets.push(widget);
        }
        if let Some(widget) = stocks {
            widgets.push(widget);
        }
        if let Some(widget) = calculation {
            widgets.push(widget);
        }
        widgets
    }
}

fn weather_location(query: &str) -> Option<String> {
    let lower = query.to_ascii_lowercase();
    let markers = [
        "weather in ",
        "weather for ",
        "weather at ",
        "forecast for ",
        "forecast in ",
        "temperature in ",
        "temperature at ",
        "how hot is it in ",
        "how cold is it in ",
        "will it rain in ",
    ];
    let mut location = None;
    for marker in markers {
        if let Some(start) = lower.find(marker) {
            location = Some(query[start + marker.len()..].trim().to_string());
            break;
        }
    }
    let mut location = location?;
    for suffix in [
        " today",
        " tomorrow",
        " this week",
        " right now",
        " now",
        "?",
        ".",
        "!",
    ] {
        if location.to_ascii_lowercase().ends_with(suffix) {
            let cut = location.len() - suffix.len();
            location.truncate(cut);
        }
    }
    let location = location.trim().trim_matches(|c: char| c == ',' || c == '.');
    if location.is_empty() || location.len() > 120 {
        return None;
    }
    Some(location.to_string())
}

async fn weather_widget(http: &reqwest::Client, query: &str) -> Result<Widget> {
    let location = weather_location(query)
        .ok_or_else(|| anyhow!("no weather location found in the question"))?;
    let geo: Value = http
        .get("https://nominatim.openstreetmap.org/search")
        .query(&[("q", location.as_str()), ("format", "json"), ("limit", "1")])
        .send()
        .await
        .context("geocoding the weather location")?
        .error_for_status()
        .context("geocoding the weather location")?
        .json()
        .await
        .context("decoding the geocoding response")?;
    let first = geo
        .as_array()
        .and_then(|items| items.first())
        .ok_or_else(|| anyhow!("location not found"))?;
    let latitude = first
        .get("lat")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("geocoder returned no latitude"))?;
    let longitude = first
        .get("lon")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("geocoder returned no longitude"))?;
    let display = first
        .get("display_name")
        .and_then(Value::as_str)
        .unwrap_or(&location)
        .to_string();

    let imperial = {
        let lower = query.to_ascii_lowercase();
        lower.contains("fahrenheit") || lower.contains("degrees f") || lower.contains("°f")
    };
    let mut parameters = vec![
        ("latitude", latitude.to_string()),
        ("longitude", longitude.to_string()),
        (
            "current",
            "weather_code,temperature_2m,is_day,relative_humidity_2m,wind_speed_10m".to_string(),
        ),
        (
            "daily",
            "weather_code,temperature_2m_max,temperature_2m_min,precipitation_probability_max"
                .to_string(),
        ),
        ("timezone", "auto".to_string()),
        ("forecast_days", "7".to_string()),
    ];
    if imperial {
        parameters.push(("temperature_unit", "fahrenheit".into()));
        parameters.push(("wind_speed_unit", "mph".into()));
    }
    let weather: Value = http
        .get("https://api.open-meteo.com/v1/forecast")
        .query(&parameters)
        .send()
        .await
        .context("fetching the forecast")?
        .error_for_status()
        .context("fetching the forecast")?
        .json()
        .await
        .context("decoding the forecast")?;

    let current = &weather["current"];
    let code = current
        .get("weather_code")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let daytime = current.get("is_day").and_then(Value::as_i64).unwrap_or(1) == 1;
    let unit = if imperial { "F" } else { "C" };
    let mut daily = Vec::new();
    if let (Some(dates), Some(codes), Some(maxima), Some(minima)) = (
        weather.pointer("/daily/time").and_then(Value::as_array),
        weather
            .pointer("/daily/weather_code")
            .and_then(Value::as_array),
        weather
            .pointer("/daily/temperature_2m_max")
            .and_then(Value::as_array),
        weather
            .pointer("/daily/temperature_2m_min")
            .and_then(Value::as_array),
    ) {
        for index in 0..dates
            .len()
            .min(codes.len())
            .min(maxima.len())
            .min(minima.len())
        {
            let day_code = codes[index].as_i64().unwrap_or(0);
            let (icon, condition) = weather_code(day_code, true);
            daily.push(json!({
                "date": dates[index],
                "max": maxima[index],
                "min": minima[index],
                "condition": condition,
                "icon": icon,
                "precipitation_probability": weather
                    .pointer("/daily/precipitation_probability_max")
                    .and_then(Value::as_array)
                    .and_then(|items| items.get(index))
                    .cloned()
                    .unwrap_or(Value::Null),
            }));
        }
    }

    let (icon, condition) = weather_code(code, daytime);
    Ok(Widget {
        kind: "weather".into(),
        title: format!("Weather in {display}"),
        data: json!({
            "location": display,
            "current": {
                "temperature": current.get("temperature_2m").cloned().unwrap_or(Value::Null),
                "unit": unit,
                "condition": condition,
                "icon": icon,
                "humidity": current.get("relative_humidity_2m").cloned().unwrap_or(Value::Null),
                "wind": current.get("wind_speed_10m").cloned().unwrap_or(Value::Null),
                "wind_unit": if imperial { "mph" } else { "km/h" },
            },
            "daily": daily,
        }),
    })
}

pub fn weather_code(code: i64, daytime: bool) -> (&'static str, &'static str) {
    match code {
        0 => {
            if daytime {
                ("clear-day", "Clear sky")
            } else {
                ("clear-night", "Clear sky")
            }
        }
        1 => {
            if daytime {
                ("cloudy-1-day", "Mainly clear")
            } else {
                ("cloudy-1-night", "Mainly clear")
            }
        }
        2 => {
            if daytime {
                ("cloudy-2-day", "Partly cloudy")
            } else {
                ("cloudy-2-night", "Partly cloudy")
            }
        }
        3 => ("cloudy-3-day", "Overcast"),
        45 | 48 => ("fog", "Fog"),
        51 | 53 | 55 => ("rainy-1", "Drizzle"),
        56 | 57 => ("frost", "Freezing drizzle"),
        61 | 63 => ("rainy-2", "Rain"),
        65 => ("rainy-3", "Heavy rain"),
        66 | 67 => ("frost", "Freezing rain"),
        71 | 73 => ("snowy-1", "Light snow"),
        75 => ("snowy-2", "Snow"),
        77 => ("snowy-3", "Snow grains"),
        80 | 81 => ("rainy-1", "Rain showers"),
        82 => ("rainy-3", "Violent rain showers"),
        85 | 86 => ("snowy-2", "Snow showers"),
        95 => ("thunderstorms", "Thunderstorm"),
        96 | 99 => ("thunderstorms", "Thunderstorm with hail"),
        _ => ("cloudy-3-day", "Unknown conditions"),
    }
}

fn known_ticker(word: &str) -> Option<&'static str> {
    match word.to_ascii_lowercase().as_str() {
        "apple" => Some("AAPL"),
        "microsoft" => Some("MSFT"),
        "tesla" => Some("TSLA"),
        "nvidia" => Some("NVDA"),
        "google" | "alphabet" => Some("GOOGL"),
        "amazon" => Some("AMZN"),
        "meta" | "facebook" => Some("META"),
        "netflix" => Some("NFLX"),
        "amd" => Some("AMD"),
        "intel" => Some("INTC"),
        "ibm" => Some("IBM"),
        "oracle" => Some("ORCL"),
        "salesforce" => Some("CRM"),
        "adobe" => Some("ADBE"),
        "paypal" => Some("PYPL"),
        "uber" => Some("UBER"),
        "spotify" => Some("SPOT"),
        "shopify" => Some("SHOP"),
        "coinbase" => Some("COIN"),
        "boeing" => Some("BA"),
        "disney" => Some("DIS"),
        "walmart" => Some("WMT"),
        "coca-cola" | "coca cola" => Some("KO"),
        "pepsi" => Some("PEP"),
        "mcdonalds" | "mcdonald's" => Some("MCD"),
        _ => None,
    }
}

fn stock_symbols(query: &str) -> Vec<String> {
    let mut symbols: Vec<String> = Vec::new();
    let words: Vec<&str> = query
        .split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == '-'))
        .filter(|word| !word.is_empty())
        .collect();
    for word in &words {
        if let Some(symbol) = known_ticker(word) {
            if !symbols.iter().any(|item| item == symbol) {
                symbols.push(symbol.to_string());
            }
        }
    }
    let ignored = [
        "A", "I", "AN", "THE", "AND", "OR", "OF", "TO", "IN", "ON", "AT", "FOR", "IS", "ARE",
        "WAS", "WHAT", "HOW", "WHY", "WHEN", "WHO", "STOCK", "STOCKS", "SHARE", "SHARES", "PRICE",
        "PRICES", "TODAY", "NOW", "MARKET", "VALUE", "COMPARE", "BETWEEN", "VS", "DOING", "UP",
        "DOWN", "BUY", "SELL", "TELL", "ME", "ABOUT", "CURRENT", "QUOTE", "CHART", "PLEASE",
    ];
    for word in &words {
        let trimmed = word.trim_matches(|c: char| c == '\'' || c == '-');
        let upper = trimmed.to_ascii_uppercase();
        if !upper.is_empty()
            && upper.len() <= 5
            && upper.chars().all(|c| c.is_ascii_alphabetic())
            && !ignored.contains(&upper.as_str())
            && trimmed.chars().all(|c| c.is_ascii_uppercase())
            && !symbols.iter().any(|item| item == &upper)
        {
            symbols.push(upper);
        }
    }
    if symbols.is_empty() {
        let lower = query.to_ascii_lowercase();
        if lower.contains("stock")
            || lower.contains("share")
            || lower.contains("ticker")
            || lower.contains("market")
        {
            for word in words {
                let upper = word.to_ascii_uppercase();
                if (1..=5).contains(&upper.len())
                    && upper.chars().all(|c| c.is_ascii_alphabetic())
                    && !ignored.contains(&upper.as_str())
                {
                    symbols.push(upper);
                    break;
                }
            }
        }
    }
    symbols.truncate(3);
    symbols
}

fn stooq_symbol(symbol: &str) -> String {
    let lower = symbol.to_ascii_lowercase();
    if lower.contains('.') || lower.starts_with('^') {
        lower
    } else {
        format!("{lower}.us")
    }
}

async fn stocks_widget(http: &reqwest::Client, query: &str) -> Result<Widget> {
    let symbols = stock_symbols(query);
    if symbols.is_empty() {
        bail!("no stock symbol found in the question");
    }
    let mut quotes = Vec::new();
    for symbol in &symbols {
        let csv = http
            .get("https://stooq.com/q/l/")
            .query(&[
                ("s", stooq_symbol(symbol)),
                ("f", "sd2t2ohlc".to_string()),
                ("h", String::new()),
                ("e", "csv".to_string()),
            ])
            .send()
            .await
            .with_context(|| format!("fetching the {symbol} quote"))?
            .error_for_status()
            .with_context(|| format!("fetching the {symbol} quote"))?
            .text()
            .await
            .with_context(|| format!("reading the {symbol} quote"))?;
        if let Some(quote) = parse_quote(symbol, &csv) {
            quotes.push(quote);
        }
    }
    if quotes.is_empty() {
        bail!("the stock lookup returned no quotes");
    }

    let mut series = Vec::new();
    for symbol in quotes
        .iter()
        .filter_map(|quote| quote.get("symbol").and_then(Value::as_str))
        .take(3)
    {
        let csv = http
            .get("https://stooq.com/q/d/l/")
            .query(&[("s", stooq_symbol(symbol)), ("i", "d".to_string())])
            .send()
            .await
            .context("fetching the stock history")?
            .error_for_status()
            .context("fetching the stock history")?
            .text()
            .await
            .context("reading the stock history")?;
        if let Some(points) = parse_series(symbol, &csv, 30) {
            series.push(points);
        }
    }

    Ok(Widget {
        kind: "stocks".into(),
        title: if quotes.len() == 1 {
            format!(
                "{} stock price",
                quotes[0]
                    .get("symbol")
                    .and_then(Value::as_str)
                    .unwrap_or("Stock")
            )
        } else {
            "Stock comparison".into()
        },
        data: json!({ "quotes": quotes, "series": series, "range": "1M" }),
    })
}

fn parse_quote(symbol: &str, csv: &str) -> Option<Value> {
    let mut lines = csv.lines().filter(|line| !line.trim().is_empty());
    let header = lines.next()?;
    if !header.to_ascii_lowercase().contains("open") {
        return None;
    }
    let row = lines.next()?;
    let fields: Vec<&str> = row.split(',').map(str::trim).collect();
    if fields.len() < 7 {
        return None;
    }
    let open: f64 = fields[3].parse().ok()?;
    let high: f64 = fields[4].parse().ok()?;
    let low: f64 = fields[5].parse().ok()?;
    let close: f64 = fields[6].parse().ok()?;
    let change = close - open;
    let change_percent = if open == 0.0 {
        0.0
    } else {
        change / open * 100.0
    };
    Some(json!({
        "symbol": symbol,
        "date": fields[1],
        "time": fields[2],
        "open": open,
        "high": high,
        "low": low,
        "price": close,
        "change": change,
        "change_percent": change_percent,
        "currency": "USD",
    }))
}

fn parse_series(symbol: &str, csv: &str, limit: usize) -> Option<Value> {
    let mut lines = csv.lines().filter(|line| !line.trim().is_empty());
    let header = lines.next()?.to_ascii_lowercase();
    if !header.contains("close") {
        return None;
    }
    let mut dates = Vec::new();
    let mut closes = Vec::new();
    for line in lines {
        let fields: Vec<&str> = line.split(',').map(str::trim).collect();
        if fields.len() < 5 {
            continue;
        }
        if let Ok(close) = fields[4].parse::<f64>() {
            dates.push(fields[0].to_string());
            closes.push(close);
        }
    }
    if closes.len() < 2 {
        return None;
    }
    let start = closes.len().saturating_sub(limit);
    let dates = dates[start..].to_vec();
    let closes = closes[start..].to_vec();
    let base = closes.first().copied().unwrap_or(1.0);
    let values: Vec<f64> = closes
        .iter()
        .map(|close| {
            if base == 0.0 {
                0.0
            } else {
                (close / base - 1.0) * 100.0
            }
        })
        .collect();
    Some(json!({
        "symbol": symbol,
        "dates": dates,
        "closes": closes,
        "values": values,
    }))
}

fn calculation_widget(query: &str) -> Result<Widget> {
    let expression = extract_expression(query)?;
    let value = evaluate(&expression)?;
    let formatted = format_number(value);
    Ok(Widget {
        kind: "calculation".into(),
        title: "Calculation".into(),
        data: json!({
            "expression": expression,
            "result": value,
            "formatted": formatted,
        }),
    })
}

pub fn extract_expression(query: &str) -> Result<String> {
    let mut candidate = query.trim().to_string();
    if let Some((_, after)) = candidate.split_once('=') {
        candidate = after.trim().to_string();
    }
    let lower = candidate.to_ascii_lowercase();
    for prefix in [
        "what is ",
        "what's ",
        "calculate ",
        "compute ",
        "how much is ",
        "evaluate ",
        "solve ",
    ] {
        if lower.starts_with(prefix) {
            candidate = candidate[prefix.len()..].to_string();
            break;
        }
    }
    while candidate.ends_with('?') || candidate.ends_with('.') || candidate.ends_with('!') {
        candidate.pop();
    }
    let candidate = candidate
        .replace("percent of", "/100*")
        .replace("percent", "/100")
        .replace('%', "/100")
        .replace("divided by", "/")
        .replace("multiplied by", "*")
        .replace("times", "*")
        .replace("plus", "+")
        .replace("minus", "-")
        .replace(" to the power of ", "^")
        .replace("squared", "^2")
        .replace("cubed", "^3");
    let candidate = candidate.trim();
    if !candidate.chars().any(|c| c.is_ascii_digit()) {
        bail!("the question does not contain a number");
    }
    if !candidate
        .chars()
        .any(|c| matches!(c, '+' | '-' | '*' | '/' | '^'))
    {
        bail!("the question does not contain a calculation");
    }
    let allowed = |c: char| {
        c.is_ascii_alphanumeric()
            || c.is_whitespace()
            || matches!(c, '.' | '(' | ')' | '+' | '-' | '*' | '/' | '^' | ',' | '%')
    };
    let start = candidate
        .char_indices()
        .find(|(_, c)| allowed(*c))
        .map(|(index, _)| index)
        .ok_or_else(|| anyhow!("no expression found"))?;
    let trimmed = &candidate[start..];
    let end = trimmed
        .char_indices()
        .find(|(_, c)| !allowed(*c))
        .map(|(index, _)| index)
        .unwrap_or(trimmed.len());
    let expression = trimmed[..end].trim().to_string();
    if expression.is_empty() {
        bail!("no expression found");
    }
    Ok(expression)
}

pub fn evaluate(expression: &str) -> Result<f64> {
    let tokens = tokenize(expression)?;
    let mut parser = Parser { tokens, index: 0 };
    let value = parser.expression()?;
    if parser.index != parser.tokens.len() {
        bail!("unexpected token at the end of the expression");
    }
    if !value.is_finite() {
        bail!("the result is not a finite number");
    }
    Ok(value)
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(f64),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Caret,
    LParen,
    RParen,
    Comma,
}

fn tokenize(input: &str) -> Result<Vec<Token>> {
    let chars: Vec<char> = input.chars().collect();
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        let c = chars[index];
        if c.is_whitespace() {
            index += 1;
            continue;
        }
        if c.is_ascii_digit() || c == '.' {
            let start = index;
            let mut seen_dot = false;
            while index < chars.len() {
                let current = chars[index];
                if current.is_ascii_digit() {
                    index += 1;
                } else if current == '.' && !seen_dot {
                    seen_dot = true;
                    index += 1;
                } else {
                    break;
                }
            }
            let raw: String = chars[start..index].iter().collect();
            let number = raw
                .parse::<f64>()
                .with_context(|| format!("invalid number '{raw}'"))?;
            tokens.push(Token::Number(number));
            continue;
        }
        if c.is_ascii_alphabetic() || c == '_' {
            let start = index;
            while index < chars.len()
                && (chars[index].is_ascii_alphanumeric() || chars[index] == '_')
            {
                index += 1;
            }
            tokens.push(Token::Ident(chars[start..index].iter().collect()));
            continue;
        }
        let token = match c {
            '+' => Token::Plus,
            '-' => Token::Minus,
            '*' => Token::Star,
            '/' => Token::Slash,
            '%' => Token::Percent,
            '^' => Token::Caret,
            '(' => Token::LParen,
            ')' => Token::RParen,
            ',' => Token::Comma,
            other => bail!("unsupported character '{other}' in the expression"),
        };
        tokens.push(token);
        index += 1;
    }
    if tokens.is_empty() {
        bail!("the expression is empty");
    }
    Ok(tokens)
}

struct Parser {
    tokens: Vec<Token>,
    index: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.index)
    }

    fn take(&mut self) -> Option<Token> {
        let token = self.tokens.get(self.index).cloned();
        if token.is_some() {
            self.index += 1;
        }
        token
    }

    fn expression(&mut self) -> Result<f64> {
        let mut value = self.term()?;
        loop {
            match self.peek() {
                Some(Token::Plus) => {
                    self.take();
                    value += self.term()?;
                }
                Some(Token::Minus) => {
                    self.take();
                    value -= self.term()?;
                }
                _ => break,
            }
        }
        Ok(value)
    }

    fn term(&mut self) -> Result<f64> {
        let mut value = self.unary()?;
        loop {
            match self.peek() {
                Some(Token::Star) => {
                    self.take();
                    value *= self.unary()?;
                }
                Some(Token::Slash) => {
                    self.take();
                    let divisor = self.unary()?;
                    if divisor == 0.0 {
                        bail!("division by zero");
                    }
                    value /= divisor;
                }
                Some(Token::Percent) => {
                    self.take();
                    let divisor = self.unary()?;
                    if divisor == 0.0 {
                        bail!("division by zero");
                    }
                    value %= divisor;
                }
                _ => break,
            }
        }
        Ok(value)
    }

    fn unary(&mut self) -> Result<f64> {
        match self.peek() {
            Some(Token::Plus) => {
                self.take();
                self.unary()
            }
            Some(Token::Minus) => {
                self.take();
                Ok(-self.unary()?)
            }
            _ => self.power(),
        }
    }

    fn power(&mut self) -> Result<f64> {
        let base = self.primary()?;
        if matches!(self.peek(), Some(Token::Caret)) {
            self.take();
            let exponent = self.unary()?;
            return Ok(base.powf(exponent));
        }
        Ok(base)
    }

    fn primary(&mut self) -> Result<f64> {
        match self.take() {
            Some(Token::Number(number)) => Ok(number),
            Some(Token::LParen) => {
                let value = self.expression()?;
                match self.take() {
                    Some(Token::RParen) => Ok(value),
                    _ => bail!("missing closing parenthesis"),
                }
            }
            Some(Token::Ident(name)) => {
                let mut arguments = Vec::new();
                if matches!(self.peek(), Some(Token::LParen)) {
                    self.take();
                    if !matches!(self.peek(), Some(Token::RParen)) {
                        loop {
                            arguments.push(self.expression()?);
                            if matches!(self.peek(), Some(Token::Comma)) {
                                self.take();
                                continue;
                            }
                            break;
                        }
                    }
                    match self.take() {
                        Some(Token::RParen) => {}
                        _ => bail!("missing closing parenthesis after function"),
                    }
                }
                call_function(&name, &arguments)
            }
            _ => bail!("unexpected token in the expression"),
        }
    }
}

fn call_function(name: &str, arguments: &[f64]) -> Result<f64> {
    let one = |expected: &str| -> Result<f64> {
        arguments
            .first()
            .copied()
            .ok_or_else(|| anyhow!("{expected} expects one argument"))
    };
    match name.to_ascii_lowercase().as_str() {
        "pi" => Ok(std::f64::consts::PI),
        "e" => Ok(std::f64::consts::E),
        "sqrt" => Ok(one("sqrt")?.sqrt()),
        "abs" => Ok(one("abs")?.abs()),
        "sin" => Ok(one("sin")?.sin()),
        "cos" => Ok(one("cos")?.cos()),
        "tan" => Ok(one("tan")?.tan()),
        "ln" => Ok(one("ln")?.ln()),
        "log" => Ok(one("log")?.log10()),
        "log2" => Ok(one("log2")?.log2()),
        "exp" => Ok(one("exp")?.exp()),
        "round" => Ok(one("round")?.round()),
        "floor" => Ok(one("floor")?.floor()),
        "ceil" => Ok(one("ceil")?.ceil()),
        "min" => {
            if arguments.is_empty() {
                bail!("min expects at least one argument");
            }
            Ok(arguments.iter().copied().fold(f64::INFINITY, f64::min))
        }
        "max" => {
            if arguments.is_empty() {
                bail!("max expects at least one argument");
            }
            Ok(arguments.iter().copied().fold(f64::NEG_INFINITY, f64::max))
        }
        "pow" => {
            if arguments.len() != 2 {
                bail!("pow expects two arguments");
            }
            Ok(arguments[0].powf(arguments[1]))
        }
        other => bail!("unknown function '{other}'"),
    }
}

fn format_number(value: f64) -> String {
    if (value - value.round()).abs() < 1e-9 && value.abs() < 1e15 {
        return format!("{}", value.round() as i64);
    }
    let mut text = format!("{value:.10}");
    while text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    if text == "-0" {
        "0".into()
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluates_arithmetic() {
        assert_eq!(evaluate("2 + 3 * 4").unwrap(), 14.0);
        assert_eq!(evaluate("(2 + 3) * 4").unwrap(), 20.0);
        assert_eq!(evaluate("2^3^2").unwrap(), 512.0);
        assert_eq!(evaluate("-5 + 2").unwrap(), -3.0);
        assert_eq!(evaluate("sqrt(16) + abs(-2)").unwrap(), 6.0);
        assert_eq!(evaluate("max(3, 9, 1)").unwrap(), 9.0);
        assert!((evaluate("sin(pi / 2)").unwrap() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn rejects_bad_expressions() {
        assert!(evaluate("1 / 0").is_err());
        assert!(evaluate("2 +").is_err());
        assert!(evaluate("sqrt(4").is_err());
        assert!(evaluate("rm -rf /").is_err());
        assert!(evaluate("unknown(2)").is_err());
    }

    #[test]
    fn extracts_expression_from_question() {
        assert_eq!(extract_expression("What is 15 * 4?").unwrap(), "15 * 4");
        assert_eq!(
            extract_expression("calculate (20 + 5) / 5").unwrap(),
            "(20 + 5) / 5"
        );
        assert_eq!(
            extract_expression("what is 20 percent of 80").unwrap(),
            "20 /100* 80"
        );
        assert!(extract_expression("what is the weather").is_err());
    }

    #[test]
    fn formats_numbers() {
        assert_eq!(format_number(42.0), "42");
        assert_eq!(format_number(3.5), "3.5");
        assert_eq!(format_number(-0.0), "0");
    }

    #[test]
    fn maps_weather_codes() {
        assert_eq!(weather_code(0, true).0, "clear-day");
        assert_eq!(weather_code(0, false).0, "clear-night");
        assert_eq!(weather_code(95, true).1, "Thunderstorm");
        assert_eq!(weather_code(65, true).0, "rainy-3");
    }

    #[test]
    fn finds_stock_symbols() {
        assert_eq!(stock_symbols("How is Apple doing?"), vec!["AAPL"]);
        let compared = stock_symbols("Compare NVDA and TSLA stock");
        assert!(compared.contains(&"NVDA".to_string()));
        assert!(compared.contains(&"TSLA".to_string()));
        assert_eq!(stock_symbols("How is the weather?"), Vec::<String>::new());
    }

    #[test]
    fn parses_stooq_quote() {
        let csv = "Symbol,Date,Time,Open,High,Low,Close,Volume\nAAPL.US,2025-01-02,22:00:00,100,110,99,105,1000\n";
        let quote = parse_quote("AAPL", csv).unwrap();
        assert_eq!(quote["price"], 105.0);
        assert_eq!(quote["change"], 5.0);
        assert_eq!(quote["change_percent"], 5.0);
    }

    #[test]
    fn parses_stooq_series() {
        let csv =
            "Date,Open,High,Low,Close,Volume\n2025-01-01,1,1,1,100,1\n2025-01-02,1,1,1,110,1\n";
        let series = parse_series("AAPL", csv, 30).unwrap();
        let change = series["values"][1].as_f64().unwrap();
        assert!((change - 10.0).abs() < 1e-9);
        assert_eq!(series["closes"][0], 100.0);
    }
}
