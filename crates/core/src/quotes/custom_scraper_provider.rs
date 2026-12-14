//! Custom scraper provider — runtime dispatch to user-defined JSON/HTML sources.

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeZone, Utc};
use log::debug;
use rust_decimal::Decimal;
use tokio::sync::Mutex;

use crate::custom_provider::model::{
    csv_row_filter_parts, expand_template, extract_html_value, latest_request_days,
    prepare_custom_provider_request, validate_url, PreparedCustomProviderRequest, TemplateContext,
    CUSTOM_PROVIDER_USER_AGENT, MAX_RESPONSE_BYTES,
};
use crate::custom_provider::service::{
    detect_html_locale, filter_csv_records, parse_csv_records, parse_number_string,
    resolve_csv_column,
};
use crate::custom_provider::store::CustomProviderRepository;
use crate::custom_provider::CustomProviderSource;
use crate::quotes::constants::DATA_SOURCE_CUSTOM_SCRAPER;
use crate::secrets::SecretStore;

use wealthfolio_market_data::errors::MarketDataError;
use wealthfolio_market_data::{
    Coverage, InstrumentKind, MarketDataProvider, ProviderCapabilities, ProviderInstrument,
    Quote as MarketQuote, QuoteContext, RateLimit,
};

const SHARED_CSV_TTL: Duration = Duration::from_secs(60 * 60);

/// How long an earlier day's file, found or missing, is remembered: a past
/// day's file does not change, and one missing for a weekend or holiday does
/// not appear. Today's is checked again after `SHARED_CSV_TTL`, as it may be
/// published later in the day.
const PAST_DAY_TTL: Duration = Duration::from_secs(24 * 60 * 60);

struct CachedCsvBody {
    url: String,
    body: String,
    expires_at: Instant,
}

/// A response body, or the server saying the URL does not exist.
enum FetchOutcome {
    Body(String),
    NotFound,
}

fn not_found_error() -> MarketDataError {
    MarketDataError::ProviderError {
        provider: DATA_SOURCE_CUSTOM_SCRAPER.to_string(),
        message: format!("HTTP {}", reqwest::StatusCode::NOT_FOUND),
    }
}

/// Provider that dispatches to user-defined custom source configurations.
pub struct CustomScraperProvider {
    repo: Arc<dyn CustomProviderRepository>,
    secret_store: Arc<dyn SecretStore>,
    client: reqwest::Client,
    /// One bounded entry, held while downloading so concurrent assets share it.
    shared_csv: Mutex<Option<CachedCsvBody>>,
    /// Dated URLs that answered 404, until they may be tried again, so a sync
    /// does not ask again for a file it just found missing. Bounded by
    /// dropping expired entries on each insert.
    missing_urls: Mutex<std::collections::HashMap<String, Instant>>,
}

impl CustomScraperProvider {
    pub fn new(
        repo: Arc<dyn CustomProviderRepository>,
        secret_store: Arc<dyn SecretStore>,
    ) -> Self {
        let client = wealthfolio_http::client_builder()
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::limited(5))
            .user_agent(CUSTOM_PROVIDER_USER_AGENT)
            .build()
            .expect("failed to build reqwest HTTP client");
        Self {
            repo,
            secret_store,
            client,
            shared_csv: Mutex::new(None),
            missing_urls: Mutex::new(std::collections::HashMap::new()),
        }
    }

    fn template_identifiers(context: Option<&QuoteContext>) -> (Option<String>, Option<String>) {
        let isin = context.and_then(|ctx| {
            ctx.identifiers
                .isin
                .as_deref()
                .map(str::to_string)
                .or_else(|| match &ctx.instrument {
                    wealthfolio_market_data::InstrumentId::Bond { isin } => {
                        Some(isin.as_ref().to_string())
                    }
                    _ => None,
                })
        });
        let mic = context.and_then(|ctx| match &ctx.instrument {
            wealthfolio_market_data::InstrumentId::Equity { mic, .. } => {
                mic.as_ref().map(|mic| mic.as_ref().to_string())
            }
            _ => None,
        });
        (isin, mic)
    }

    /// Expand URL template variables using the shared template engine.
    #[cfg(test)]
    fn expand_url(
        url: &str,
        symbol: &str,
        context: Option<&QuoteContext>,
        from: Option<&str>,
        to: Option<&str>,
    ) -> String {
        let (isin_owned, mic_owned) = Self::template_identifiers(context);

        let currency = context
            .and_then(|ctx| ctx.currency_hint.as_deref())
            .unwrap_or("USD");

        let tctx = TemplateContext {
            symbol,
            currency,
            isin: isin_owned.as_deref(),
            mic: mic_owned.as_deref(),
            from,
            to,
            today: None,
        };

        expand_template(url, &tctx).expect("test URL template should be valid")
    }

    fn source_has_identity_placeholder(source: &CustomProviderSource) -> bool {
        let has_identity =
            |template: &str| template.contains("{SYMBOL}") || template.contains("{ISIN}");
        has_identity(&source.url)
            || (matches!(source.method, crate::custom_provider::HttpMethod::Post)
                && source.body.as_deref().is_some_and(has_identity))
    }

    /// Fetch body from URL with simple 1-retry on 5xx/network errors, telling
    /// a 404 apart from other failures.
    async fn fetch_outcome(
        &self,
        request: &PreparedCustomProviderRequest,
    ) -> Result<FetchOutcome, MarketDataError> {
        let url = &request.url;
        let do_fetch = || request.request_builder(&self.client).send();

        let response = match do_fetch().await {
            Ok(resp) if resp.status().is_server_error() => {
                debug!("CustomScraper: 5xx from {}, retrying once", url);
                tokio::time::sleep(Duration::from_secs(1)).await;
                do_fetch().await.map_err(MarketDataError::Network)?
            }
            Ok(resp) => resp,
            Err(_e) => {
                debug!("CustomScraper: network error from {}, retrying once", url);
                tokio::time::sleep(Duration::from_secs(1)).await;
                do_fetch().await.map_err(MarketDataError::Network)?
            }
        };

        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(FetchOutcome::NotFound);
        }
        if !response.status().is_success() {
            return Err(MarketDataError::ProviderError {
                provider: DATA_SOURCE_CUSTOM_SCRAPER.to_string(),
                message: format!("HTTP {}", response.status()),
            });
        }

        if let Some(len) = response.content_length() {
            if len > MAX_RESPONSE_BYTES as u64 {
                return Err(MarketDataError::ProviderError {
                    provider: DATA_SOURCE_CUSTOM_SCRAPER.to_string(),
                    message: format!(
                        "Response body too large ({} bytes, max {})",
                        len, MAX_RESPONSE_BYTES
                    ),
                });
            }
        }
        let body_bytes = response.bytes().await.map_err(MarketDataError::Network)?;
        if body_bytes.len() > MAX_RESPONSE_BYTES {
            return Err(MarketDataError::ProviderError {
                provider: DATA_SOURCE_CUSTOM_SCRAPER.to_string(),
                message: format!(
                    "Response body too large ({} bytes, max {})",
                    body_bytes.len(),
                    MAX_RESPONSE_BYTES
                ),
            });
        }
        String::from_utf8(body_bytes.to_vec())
            .map(FetchOutcome::Body)
            .map_err(|e| MarketDataError::ProviderError {
                provider: DATA_SOURCE_CUSTOM_SCRAPER.to_string(),
                message: format!("Response body is not valid UTF-8: {}", e),
            })
    }

    /// Whether `url` answered 404 recently enough not to ask again.
    async fn is_known_missing(&self, url: &str) -> bool {
        self.missing_urls
            .lock()
            .await
            .get(url)
            .is_some_and(|expires_at| Instant::now() < *expires_at)
    }

    async fn remember_missing(&self, url: &str, ttl: Duration) {
        let now = Instant::now();
        let mut missing = self.missing_urls.lock().await;
        missing.retain(|_, expires_at| now < *expires_at);
        missing.insert(url.to_string(), now + ttl);
    }

    /// Share one whole-market CSV response between assets. The entry is bounded by
    /// `MAX_RESPONSE_BYTES`; different or expired URLs are fetched and replace it.
    /// `ttl` is how long a fetched body, or with `remember_missing` a 404, is
    /// kept. Both are checked under the lock, so assets syncing together ask
    /// for a missing day's file once.
    async fn fetch_shared_csv_body(
        &self,
        request: &PreparedCustomProviderRequest,
        ttl: Duration,
        remember_missing: bool,
    ) -> Result<FetchOutcome, MarketDataError> {
        let mut cached = self.shared_csv.lock().await;
        if let Some(entry) = cached
            .as_ref()
            .filter(|entry| entry.url == request.url && Instant::now() < entry.expires_at)
        {
            return Ok(FetchOutcome::Body(entry.body.clone()));
        }
        if remember_missing && self.is_known_missing(&request.url).await {
            return Ok(FetchOutcome::NotFound);
        }

        let outcome = self.fetch_outcome(request).await?;
        if remember_missing && matches!(outcome, FetchOutcome::NotFound) {
            self.remember_missing(&request.url, ttl).await;
        }
        // Match AMFI's behavior of caching only a response that parsed successfully.
        if let FetchOutcome::Body(body) = &outcome {
            if parse_csv_records(body).is_some() {
                *cached = Some(CachedCsvBody {
                    url: request.url.clone(),
                    body: body.clone(),
                    expires_at: Instant::now() + ttl,
                });
            }
        }
        Ok(outcome)
    }

    /// Load and execute a source config, returning a single quote.
    async fn fetch_from_source(
        &self,
        source: &CustomProviderSource,
        symbol: &str,
        currency_hint: Option<&str>,
        context: Option<&QuoteContext>,
    ) -> Result<MarketQuote, MarketDataError> {
        let quotes = self
            .fetch_from_source_with_dates(source, symbol, currency_hint, context, None, None)
            .await?;
        quotes
            .into_iter()
            .next()
            .ok_or_else(|| MarketDataError::ProviderError {
                provider: DATA_SOURCE_CUSTOM_SCRAPER.to_string(),
                message: format!("No quote extracted for symbol '{}'", symbol),
            })
    }

    async fn fetch_latest_from_historical_sources(
        &self,
        context: &QuoteContext,
        symbol: &str,
        currency_hint: Option<&str>,
    ) -> Result<MarketQuote, MarketDataError> {
        let sources = self.find_sources(context, "historical")?;
        let to = Utc::now();
        let from = to - chrono::Duration::days(90);
        let from_str = from.format("%Y-%m-%d").to_string();
        let to_str = to.format("%Y-%m-%d").to_string();

        let mut last_err = None;
        for source in &sources {
            let sym = Self::resolve_symbol(context, source, symbol);
            match self
                .fetch_from_source_with_dates(
                    source,
                    &sym,
                    currency_hint,
                    Some(context),
                    Some(&from_str),
                    Some(&to_str),
                )
                .await
            {
                Ok(quotes) => {
                    if let Some(quote) = quotes.into_iter().max_by_key(|q| q.timestamp) {
                        return Ok(quote);
                    }
                    last_err = Some((
                        source.provider_id.clone(),
                        MarketDataError::ProviderError {
                            provider: DATA_SOURCE_CUSTOM_SCRAPER.to_string(),
                            message: format!("No historical quotes extracted for symbol '{}'", sym),
                        },
                    ));
                }
                Err(e) => {
                    log::debug!(
                        "CustomScraper [{}]: historical latest fallback failed for '{}': {}",
                        source.provider_id,
                        sym,
                        e
                    );
                    last_err = Some((source.provider_id.clone(), e));
                }
            }
        }

        let (pid, e) = last_err.unwrap_or_else(|| {
            (
                "unknown".to_string(),
                MarketDataError::ProviderError {
                    provider: DATA_SOURCE_CUSTOM_SCRAPER.to_string(),
                    message: "No historical providers found".to_string(),
                },
            )
        });
        Err(MarketDataError::ProviderError {
            provider: DATA_SOURCE_CUSTOM_SCRAPER.to_string(),
            message: format!("[{}] {}", pid, extract_inner_message(&e)),
        })
    }

    /// Load and execute a source config, returning one or more quotes.
    async fn fetch_from_source_with_dates(
        &self,
        source: &CustomProviderSource,
        symbol: &str,
        currency_hint: Option<&str>,
        context: Option<&QuoteContext>,
        from: Option<&str>,
        to: Option<&str>,
    ) -> Result<Vec<MarketQuote>, MarketDataError> {
        // Default price fallback — if URL is empty, return static price
        if source.url.is_empty() {
            if let Some(price) = source.default_price {
                let close = to_decimal(price);
                let currency = currency_hint.unwrap_or("USD").to_string();
                let src = format!("{}:{}", DATA_SOURCE_CUSTOM_SCRAPER, source.provider_id);
                return Ok(vec![MarketQuote::new(Utc::now(), close, currency, src)]);
            }
            return Err(MarketDataError::ProviderError {
                provider: DATA_SOURCE_CUSTOM_SCRAPER.to_string(),
                message: "No URL and no default_price configured".to_string(),
            });
        }

        let (isin, mic) = Self::template_identifiers(context);
        let row_filter_parts = csv_row_filter_parts(
            &source.format,
            source.row_filter_column.as_deref(),
            source.row_filter_value.as_deref(),
        )
        .map_err(|message| MarketDataError::ValidationFailed {
            message: message.to_string(),
        })?;
        let share_csv_response = source.format == "csv"
            && source.share_response == Some(true)
            && row_filter_parts.is_some()
            && matches!(source.method, crate::custom_provider::HttpMethod::Get)
            && !source
                .headers
                .as_deref()
                .is_some_and(|headers| !headers.trim().is_empty());

        // A latest request whose template names `{TODAY}` tries today, then
        // earlier days, until a day's file is there; any other request tries
        // once. Files known to be missing are skipped without a request.
        let days = if from.is_none() && to.is_none() {
            latest_request_days(&source.url, source.body.as_deref())
        } else {
            vec![None]
        };
        let steps_back = days.len() > 1;
        let mut fetched: Option<(String, Option<String>)> = None;
        let mut failure: Option<MarketDataError> = None;
        for (offset, day) in days.iter().enumerate() {
            let tctx = TemplateContext {
                symbol,
                currency: currency_hint.unwrap_or("USD"),
                isin: isin.as_deref(),
                mic: mic.as_deref(),
                from,
                to,
                today: day.as_deref(),
            };
            let request = prepare_custom_provider_request(
                &source.method,
                &source.format,
                &source.url,
                source.headers.as_deref(),
                source.body.as_deref(),
                &tctx,
                |value| self.resolve_secret(value),
            )
            .map_err(|error| match error {
                crate::custom_provider::model::PrepareRequestError::Template(error) => {
                    MarketDataError::ValidationFailed {
                        message: error.to_string(),
                    }
                }
                crate::custom_provider::model::PrepareRequestError::Header(error) => error,
            })?;
            validate_url(&request.url).map_err(|e| MarketDataError::ProviderError {
                provider: DATA_SOURCE_CUSTOM_SCRAPER.to_string(),
                message: e.to_string(),
            })?;

            if steps_back && self.is_known_missing(&request.url).await {
                failure = Some(not_found_error());
                continue;
            }
            // Today's file may still change or appear; an earlier day's will not.
            let ttl = if offset == 0 {
                SHARED_CSV_TTL
            } else {
                PAST_DAY_TTL
            };

            debug!(
                "CustomScraper: fetching {} for symbol '{}'",
                request.url, symbol
            );
            let outcome = if share_csv_response {
                self.fetch_shared_csv_body(&request, ttl, steps_back).await
            } else {
                self.fetch_outcome(&request).await
            };
            match outcome {
                Ok(FetchOutcome::Body(body)) => {
                    fetched = Some((body, day.clone()));
                    break;
                }
                Ok(FetchOutcome::NotFound) => {
                    if steps_back {
                        debug!(
                            "CustomScraper [{}]: {} not found, trying the day before",
                            source.provider_id, request.url
                        );
                        if !share_csv_response {
                            self.remember_missing(&request.url, ttl).await;
                        }
                    }
                    failure = Some(not_found_error());
                }
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            }
        }

        let (body, day) = match fetched {
            Some(found) => found,
            None => {
                // Fall back to default_price on fetch failure
                if let Some(price) = source.default_price {
                    let close = to_decimal(price);
                    let currency = currency_hint.unwrap_or("USD").to_string();
                    let src = format!("{}:{}", DATA_SOURCE_CUSTOM_SCRAPER, source.provider_id);
                    return Ok(vec![MarketQuote::new(Utc::now(), close, currency, src)]);
                }
                return Err(failure.unwrap_or_else(not_found_error));
            }
        };
        // An earlier day's file prices that day, not now.
        let fallback_date = day
            .as_deref()
            .and_then(|day| NaiveDate::parse_from_str(day, "%Y-%m-%d").ok())
            .filter(|day| *day < Utc::now().date_naive());
        let tctx = TemplateContext {
            symbol,
            currency: currency_hint.unwrap_or("USD"),
            isin: isin.as_deref(),
            mic: mic.as_deref(),
            from,
            to,
            today: day.as_deref(),
        };
        let row_filter = row_filter_parts
            .map(|(column, value)| {
                let column = expand_template(column, &tctx).map_err(|error| {
                    MarketDataError::ValidationFailed {
                        message: error.to_string(),
                    }
                })?;
                let value = expand_template(value, &tctx).map_err(|error| {
                    MarketDataError::ValidationFailed {
                        message: error.to_string(),
                    }
                })?;
                Ok::<_, MarketDataError>((column, value))
            })
            .transpose()?;

        let currency = resolve_currency(source, &body, &tctx)?;

        // Auto-detect locale from HTML lang if not explicitly set
        let locale = source.locale.as_deref().map(|s| s.to_string()).or_else(|| {
            if matches!(source.format.as_str(), "html" | "html_table") {
                detect_html_locale(&body)
            } else {
                None
            }
        });
        let locale_ref = locale.as_deref();

        match source.format.as_str() {
            "html_table" => {
                let rows = extract_table_rows(&body, source, locale_ref);
                if rows.is_empty() {
                    return Err(MarketDataError::ProviderError {
                        provider: DATA_SOURCE_CUSTOM_SCRAPER.to_string(),
                        message: format!(
                            "No rows extracted from HTML table for symbol '{}'",
                            symbol
                        ),
                    });
                }
                Ok(rows_to_quotes(rows, source, &currency, fallback_date))
            }
            "csv" => {
                let rows = extract_csv_rows(
                    &body,
                    source,
                    locale_ref,
                    row_filter
                        .as_ref()
                        .map(|(column, value)| (column.as_str(), value.as_str())),
                );
                if rows.is_empty() {
                    return Err(MarketDataError::ProviderError {
                        provider: DATA_SOURCE_CUSTOM_SCRAPER.to_string(),
                        message: format!("No rows extracted from CSV for symbol '{}'", symbol),
                    });
                }
                Ok(rows_to_quotes(rows, source, &currency, fallback_date))
            }
            "json" => {
                let rows = extract_json_rows(&body, source, &tctx, locale_ref)?;
                if rows.is_empty() {
                    return Err(MarketDataError::ProviderError {
                        provider: DATA_SOURCE_CUSTOM_SCRAPER.to_string(),
                        message: format!(
                            "Could not extract price from path '{}' for symbol '{}'",
                            source.price_path, symbol
                        ),
                    });
                }
                Ok(rows_to_quotes(rows, source, &currency, fallback_date))
            }
            "html" => {
                let price =
                    extract_html_value(&body, &source.price_path, locale_ref).ok_or_else(|| {
                        MarketDataError::ProviderError {
                            provider: format!(
                                "{}:{}",
                                DATA_SOURCE_CUSTOM_SCRAPER, source.provider_id
                            ),
                            message: format!(
                                "Could not extract price using CSS selector '{}' for symbol '{}'",
                                source.price_path, symbol
                            ),
                        }
                    })?;

                let close = apply_factor_invert(price, source);
                let high = source
                    .high_path
                    .as_ref()
                    .and_then(|p| extract_html_value(&body, p, locale_ref))
                    .map(|v| apply_factor_invert(v, source));
                let low = source
                    .low_path
                    .as_ref()
                    .and_then(|p| extract_html_value(&body, p, locale_ref))
                    .map(|v| apply_factor_invert(v, source));
                let volume = source
                    .volume_path
                    .as_ref()
                    .and_then(|p| extract_html_value(&body, p, locale_ref));

                let src = format!("{}:{}", DATA_SOURCE_CUSTOM_SCRAPER, source.provider_id);
                let timestamp = fallback_date
                    .and_then(|day| parse_date_to_utc(day, source.date_timezone.as_deref()))
                    .unwrap_or_else(Utc::now);
                let mut quote = MarketQuote::new(timestamp, to_decimal(close), currency, src);
                quote.high = high.map(to_decimal);
                quote.low = low.map(to_decimal);
                quote.volume = volume.map(to_decimal);
                Ok(vec![quote])
            }
            _ => Err(MarketDataError::ProviderError {
                provider: DATA_SOURCE_CUSTOM_SCRAPER.to_string(),
                message: format!("Unsupported format: {}", source.format),
            }),
        }
    }

    /// Resolve __SECRET__ placeholders in header values.
    fn resolve_secret(&self, val: &str) -> Result<String, MarketDataError> {
        if let Some(key) = val.strip_prefix("__SECRET__") {
            self.secret_store
                .get_secret(key)
                .ok()
                .flatten()
                .ok_or_else(|| MarketDataError::ProviderError {
                    provider: DATA_SOURCE_CUSTOM_SCRAPER.to_string(),
                    message: format!("Secret '{}' not found", key),
                })
        } else {
            Ok(val.to_string())
        }
    }
}

#[async_trait]
impl MarketDataProvider for CustomScraperProvider {
    fn id(&self) -> &'static str {
        DATA_SOURCE_CUSTOM_SCRAPER
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            instrument_kinds: &[
                InstrumentKind::Equity,
                InstrumentKind::Crypto,
                InstrumentKind::Fx,
                InstrumentKind::Metal,
                InstrumentKind::Bond,
                InstrumentKind::Option,
            ],
            coverage: Coverage::global_best_effort(),
            supports_latest: true,
            supports_historical: true,
            supports_search: false,
            supports_profile: false,
            supports_dividends: false,
        }
    }

    fn rate_limit(&self) -> RateLimit {
        RateLimit {
            requests_per_minute: 30,
            max_concurrency: 2,
            min_delay: Duration::from_millis(500),
        }
    }

    async fn get_latest_quote(
        &self,
        context: &QuoteContext,
        instrument: ProviderInstrument,
    ) -> Result<MarketQuote, MarketDataError> {
        let symbol = match &instrument {
            ProviderInstrument::EquitySymbol { symbol } => symbol.to_string(),
            _ => {
                return Err(MarketDataError::ProviderError {
                    provider: DATA_SOURCE_CUSTOM_SCRAPER.to_string(),
                    message: "Unexpected instrument type".to_string(),
                })
            }
        };

        let currency_hint = context.currency_hint.as_deref();

        let sources = self.find_sources(context, "latest").ok();
        let mut last_err = None;
        if let Some(sources) = sources {
            for source in &sources {
                let sym = Self::resolve_symbol(context, source, &symbol);
                match self
                    .fetch_from_source(source, &sym, currency_hint, Some(context))
                    .await
                {
                    Ok(quote) => return Ok(quote),
                    Err(e) => {
                        log::debug!(
                            "CustomScraper [{}]: failed for symbol '{}': {}",
                            source.provider_id,
                            sym,
                            e
                        );
                        last_err = Some((source.provider_id.clone(), e));
                    }
                }
            }
        }

        match self
            .fetch_latest_from_historical_sources(context, &symbol, currency_hint)
            .await
        {
            Ok(quote) => Ok(quote),
            Err(historical_err) => {
                let Some((pid, e)) = last_err else {
                    return Err(historical_err);
                };
                log::debug!(
                    "CustomScraper: latest source failed and historical fallback also failed: {}",
                    historical_err
                );
                Err(MarketDataError::ProviderError {
                    provider: DATA_SOURCE_CUSTOM_SCRAPER.to_string(),
                    message: format!("[{}] {}", pid, extract_inner_message(&e)),
                })
            }
        }
    }

    async fn get_historical_quotes(
        &self,
        context: &QuoteContext,
        instrument: ProviderInstrument,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<MarketQuote>, MarketDataError> {
        let symbol = match &instrument {
            ProviderInstrument::EquitySymbol { symbol } => symbol.to_string(),
            _ => {
                return Err(MarketDataError::ProviderError {
                    provider: DATA_SOURCE_CUSTOM_SCRAPER.to_string(),
                    message: "Unexpected instrument type".to_string(),
                })
            }
        };

        // Try historical sources first, fall back to latest
        let historical_sources = self.find_sources(context, "historical").ok();
        let currency_hint = context.currency_hint.as_deref();

        if let Some(sources) = historical_sources {
            let from_str = start.format("%Y-%m-%d").to_string();
            let to_str = end.format("%Y-%m-%d").to_string();
            let mut last_err = None;
            for source in &sources {
                let sym = Self::resolve_symbol(context, source, &symbol);
                match self
                    .fetch_from_source_with_dates(
                        source,
                        &sym,
                        currency_hint,
                        Some(context),
                        Some(&from_str),
                        Some(&to_str),
                    )
                    .await
                {
                    Ok(quotes) => return Ok(quotes),
                    Err(e) => {
                        log::debug!(
                            "CustomScraper [{}]: historical failed for '{}': {}",
                            source.provider_id,
                            sym,
                            e
                        );
                        last_err = Some((source.provider_id.clone(), e));
                    }
                }
            }
            if let Some((pid, e)) = last_err {
                return Err(MarketDataError::ProviderError {
                    provider: DATA_SOURCE_CUSTOM_SCRAPER.to_string(),
                    message: format!("[{}] {}", pid, extract_inner_message(&e)),
                });
            }
        }

        // Fall back to latest sources — returns a single-element vec
        let latest_sources = self.find_sources(context, "latest")?;
        let mut last_err = None;
        for source in &latest_sources {
            let sym = Self::resolve_symbol(context, source, &symbol);
            match self
                .fetch_from_source(source, &sym, currency_hint, Some(context))
                .await
            {
                Ok(quote) => return Ok(vec![quote]),
                Err(e) => {
                    log::debug!(
                        "CustomScraper [{}]: latest fallback failed for '{}': {}",
                        source.provider_id,
                        sym,
                        e
                    );
                    last_err = Some((source.provider_id.clone(), e));
                }
            }
        }

        let (pid, e) = last_err.unwrap_or_else(|| {
            (
                "unknown".to_string(),
                MarketDataError::ProviderError {
                    provider: DATA_SOURCE_CUSTOM_SCRAPER.to_string(),
                    message: "No providers found".to_string(),
                },
            )
        });
        Err(MarketDataError::ProviderError {
            provider: DATA_SOURCE_CUSTOM_SCRAPER.to_string(),
            message: format!("[{}] {}", pid, extract_inner_message(&e)),
        })
    }
}

impl CustomScraperProvider {
    /// Find candidate sources for the given kind.
    /// If the security is assigned to a custom provider, returns that provider's source.
    /// Otherwise, returns sources from enabled custom providers that allow fallback use and
    /// whose URL or body contains an identity placeholder (general-purpose sources that work
    /// like built-in providers).
    fn find_sources(
        &self,
        context: &QuoteContext,
        kind: &str,
    ) -> Result<Vec<CustomProviderSource>, MarketDataError> {
        // Assigned provider — use it directly. A leftover code under another chosen
        // provider is ignored, so only fallback providers can serve that security.
        if let Some(code) = context.assigned_custom_provider() {
            let source = self
                .repo
                .get_source_by_kind(code, kind)
                .map_err(|e| MarketDataError::ProviderError {
                    provider: DATA_SOURCE_CUSTOM_SCRAPER.to_string(),
                    message: format!("Failed to load source config: {}", e),
                })?
                // The repository returns nothing for disabled or deleted providers too.
                .ok_or_else(|| MarketDataError::ProviderError {
                    provider: DATA_SOURCE_CUSTOM_SCRAPER.to_string(),
                    message: format!(
                        "Custom provider '{}' is disabled, deleted, or has no '{}' source",
                        code, kind
                    ),
                })?;
            return Ok(vec![source]);
        }

        // No explicit code — collect general-purpose sources whose URL or body contains an
        // identity placeholder from enabled fallback providers, tried in priority order.
        let providers = self
            .repo
            .get_all()
            .map_err(|e| MarketDataError::ProviderError {
                provider: DATA_SOURCE_CUSTOM_SCRAPER.to_string(),
                message: format!("Failed to list custom providers: {}", e),
            })?;

        let sources: Vec<CustomProviderSource> = providers
            .into_iter()
            .filter(|p| p.enabled && p.use_as_fallback)
            .flat_map(|p| p.sources.into_iter().filter(|s| s.kind == kind))
            .filter(Self::source_has_identity_placeholder)
            .collect();

        if sources.is_empty() {
            return Err(MarketDataError::NotSupported {
                operation: format!("{} quotes", kind),
                provider: DATA_SOURCE_CUSTOM_SCRAPER.to_string(),
            });
        }

        Ok(sources)
    }

    /// Resolve the symbol for a specific custom provider source.
    /// Checks overrides keyed as `CUSTOM:<provider_id>` first, then falls back to the default symbol.
    fn resolve_symbol(
        context: &QuoteContext,
        source: &CustomProviderSource,
        default_symbol: &str,
    ) -> String {
        let override_key = format!("CUSTOM:{}", source.provider_id);
        if let Some(overrides) = &context.overrides {
            if let Some(instrument) = overrides.get(&override_key) {
                return instrument.to_symbol_string();
            }
        }
        default_symbol.to_string()
    }
}

// ─── Extracted row type ──────────────────────────────────────────────────────

struct ExtractedRow {
    date: Option<NaiveDate>,
    close: f64,
    open: Option<f64>,
    high: Option<f64>,
    low: Option<f64>,
    volume: Option<f64>,
}

// ─── Conversion helpers ──────────────────────────────────────────────────────

fn to_decimal(v: f64) -> Decimal {
    Decimal::try_from(v)
        .or_else(|_| Decimal::from_f64_retain(v).ok_or(()))
        .unwrap_or_default()
}

/// Extract the inner message from a MarketDataError, avoiding redundant "Provider error: X -" wrapping.
fn extract_inner_message(e: &MarketDataError) -> String {
    match e {
        MarketDataError::ProviderError { message, .. } => message.clone(),
        other => other.to_string(),
    }
}

fn apply_factor_invert(mut price: f64, source: &CustomProviderSource) -> f64 {
    if let Some(factor) = source.factor {
        price *= factor;
    }
    if source.invert == Some(true) && price != 0.0 {
        price = 1.0 / price;
    }
    price
}

fn resolve_currency(
    source: &CustomProviderSource,
    body: &str,
    tctx: &TemplateContext<'_>,
) -> Result<String, MarketDataError> {
    if source.format == "json" {
        let extracted = source
            .currency_path
            .as_ref()
            .map(|cp| {
                expand_template(cp, tctx).map_err(|error| MarketDataError::ValidationFailed {
                    message: error.to_string(),
                })
            })
            .transpose()?
            .and_then(|cp| extract_json_string(body, &cp));
        Ok(extracted.unwrap_or_else(|| tctx.currency.to_string()))
    } else {
        Ok(tctx.currency.to_string())
    }
}

/// `fallback_date` dates a row with no date of its own, for a file of an
/// earlier day; without one such a row is dated now.
fn rows_to_quotes(
    rows: Vec<ExtractedRow>,
    source: &CustomProviderSource,
    currency: &str,
    fallback_date: Option<NaiveDate>,
) -> Vec<MarketQuote> {
    rows.into_iter()
        .map(|row| {
            let close = apply_factor_invert(row.close, source);
            let ts = row
                .date
                .or(fallback_date)
                .and_then(|d| parse_date_to_utc(d, source.date_timezone.as_deref()))
                .unwrap_or_else(|| {
                    debug!(
                        "CustomScraper [{}]: date missing or failed to convert to UTC, defaulting to now",
                        source.provider_id
                    );
                    Utc::now()
                });

            let src = format!("{}:{}", DATA_SOURCE_CUSTOM_SCRAPER, source.provider_id);
            let mut quote = MarketQuote::new(ts, to_decimal(close), currency.to_string(), src);
            quote.open = row.open.map(|v| to_decimal(apply_factor_invert(v, source)));
            quote.high = row.high.map(|v| to_decimal(apply_factor_invert(v, source)));
            quote.low = row.low.map(|v| to_decimal(apply_factor_invert(v, source)));
            quote.volume = row.volume.map(to_decimal);
            quote
        })
        .collect()
}

/// Convert a NaiveDate to DateTime<Utc>, optionally applying a timezone.
fn parse_date_to_utc(date: NaiveDate, tz_name: Option<&str>) -> Option<DateTime<Utc>> {
    let noon = date.and_hms_opt(12, 0, 0)?;
    if let Some(tz_str) = tz_name {
        if let Ok(tz) = tz_str.parse::<chrono_tz::Tz>() {
            return tz
                .from_local_datetime(&noon)
                .single()
                .map(|dt| dt.with_timezone(&Utc));
        }
    }
    Some(DateTime::<Utc>::from_naive_utc_and_offset(noon, Utc))
}

// ─── Date parsing ────────────────────────────────────────────────────────────

const COMMON_DATE_FORMATS: &[&str] = &[
    "%Y-%m-%d",
    "%d/%m/%Y",
    "%m/%d/%Y",
    "%d.%m.%Y",
    "%d-%m-%Y",
    "%B %d, %Y",
    "%A, %B %d, %Y",
    "%b %d, %Y",
    "%a, %b %d, %Y",
    "%d %b %Y",
    "%d %B %Y",
    "%Y%m%d",
];

const COMMON_DATETIME_FORMATS: &[&str] = &[
    "%Y-%m-%dT%H:%M:%S%.f",
    "%Y-%m-%dT%H:%M:%S",
    "%Y-%m-%d %H:%M:%S%.f",
    "%Y-%m-%d %H:%M:%S",
];

fn parse_date(s: &str, explicit_format: Option<&str>) -> Option<NaiveDate> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(fmt) = explicit_format {
        return NaiveDate::parse_from_str(s, fmt).ok();
    }
    if let Ok(n) = s.parse::<i64>() {
        return parse_numeric_date(n);
    }
    // ISO 8601 / RFC 3339 datetime with timezone (e.g. "2026-03-30T12:00:00Z", "...+00:00").
    // Use the local date from the offset so later date_timezone handling stays consistent
    // with how bare dates are interpreted downstream.
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt.date_naive());
    }
    for fmt in COMMON_DATETIME_FORMATS {
        if let Ok(dt) = NaiveDateTime::parse_from_str(s, fmt) {
            return Some(dt.date());
        }
    }
    for fmt in COMMON_DATE_FORMATS {
        if let Ok(d) = NaiveDate::parse_from_str(s, fmt) {
            return Some(d);
        }
    }
    None
}

fn parse_numeric_date(n: i64) -> Option<NaiveDate> {
    // Excel/Lotus day serial: days since 1899-12-30 (accounts for the 1900 leap-year bug).
    // Values below 100_000 cover years 1900–2173, which excludes plausible unix-second
    // price timestamps (Jan 1970 + 100_000 s = Jan 2 1970, never a real quote date).
    if (1..100_000).contains(&n) {
        let base = NaiveDate::from_ymd_opt(1899, 12, 30)?;
        return base.checked_add_signed(chrono::Duration::days(n));
    }
    let secs = if n > 9_999_999_999 { n / 1000 } else { n };
    DateTime::from_timestamp(secs, 0).map(|dt| dt.naive_utc().date())
}

/// Extract text from a table cell, preferring the first child element's text
/// to avoid concatenating multiple responsive variants (e.g., full and abbreviated dates).
fn extract_first_text_content(el: scraper::ElementRef) -> String {
    // If the cell has child elements, use the first one's text
    let child_sel = scraper::Selector::parse("*").expect("valid CSS selector '*'");
    if let Some(first_child) = el.select(&child_sel).next() {
        let text = first_child.text().collect::<String>();
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    // Fall back to direct text content
    el.text().collect::<String>().trim().to_string()
}

// ─── HTML table multi-row extraction ─────────────────────────────────────────

fn extract_table_rows(
    body: &str,
    source: &CustomProviderSource,
    locale: Option<&str>,
) -> Vec<ExtractedRow> {
    let document = scraper::Html::parse_document(body);
    let table_sel = match scraper::Selector::parse("table") {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    let tr_sel = scraper::Selector::parse("tr").expect("valid CSS selector 'tr'");
    let td_sel = scraper::Selector::parse("td").expect("valid CSS selector 'td'");

    let (table_idx, close_col) = match parse_table_col_path(&source.price_path) {
        Some(v) => v,
        None => return Vec::new(),
    };
    let date_col = source
        .date_path
        .as_ref()
        .and_then(|p| parse_table_col_path(p))
        .map(|(_, c)| c);
    let open_col = source
        .open_path
        .as_ref()
        .and_then(|p| parse_table_col_path(p))
        .map(|(_, c)| c);
    let high_col = source
        .high_path
        .as_ref()
        .and_then(|p| parse_table_col_path(p))
        .map(|(_, c)| c);
    let low_col = source
        .low_path
        .as_ref()
        .and_then(|p| parse_table_col_path(p))
        .map(|(_, c)| c);
    let volume_col = source
        .volume_path
        .as_ref()
        .and_then(|p| parse_table_col_path(p))
        .map(|(_, c)| c);

    let table_el = match document.select(&table_sel).nth(table_idx) {
        Some(t) => t,
        None => return Vec::new(),
    };

    let date_fmt = source.date_format.as_deref();
    let mut rows = Vec::new();

    for tr in table_el.select(&tr_sel) {
        let cells: Vec<String> = tr
            .select(&td_sel)
            .map(|el| extract_first_text_content(el))
            .collect();
        if cells.is_empty() || close_col >= cells.len() {
            continue;
        }

        let close = match parse_number_string(&cells[close_col], locale) {
            Some(v) => v,
            None => continue,
        };

        let date = date_col
            .and_then(|c| cells.get(c))
            .and_then(|s| parse_date(s, date_fmt));
        let open = open_col
            .and_then(|c| cells.get(c))
            .and_then(|s| parse_number_string(s, locale));
        let high = high_col
            .and_then(|c| cells.get(c))
            .and_then(|s| parse_number_string(s, locale));
        let low = low_col
            .and_then(|c| cells.get(c))
            .and_then(|s| parse_number_string(s, locale));
        let volume = volume_col
            .and_then(|c| cells.get(c))
            .and_then(|s| parse_number_string(s, locale));

        rows.push(ExtractedRow {
            date,
            close,
            open,
            high,
            low,
            volume,
        });
    }

    rows
}

/// Parse a "table_idx:col_idx" path.
fn parse_table_col_path(path: &str) -> Option<(usize, usize)> {
    let parts: Vec<&str> = path.split(':').collect();
    if parts.len() != 2 {
        return None;
    }
    Some((parts[0].parse().ok()?, parts[1].parse().ok()?))
}

// ─── CSV multi-row extraction ────────────────────────────────────────────────

fn extract_csv_rows(
    body: &str,
    source: &CustomProviderSource,
    locale: Option<&str>,
    row_filter: Option<(&str, &str)>,
) -> Vec<ExtractedRow> {
    let records = match parse_csv_records(body) {
        Some(r) => r,
        None => return Vec::new(),
    };
    let records = match row_filter {
        Some((column, value)) => match filter_csv_records(records, column, value) {
            Some(filtered) => filtered,
            None => return Vec::new(),
        },
        None => records,
    };
    if records.len() < 2 {
        return Vec::new();
    }

    let headers = &records[0];
    let close_col = match resolve_csv_column(headers, &source.price_path) {
        Some(c) => c,
        None => return Vec::new(),
    };
    let date_col = source
        .date_path
        .as_ref()
        .and_then(|p| resolve_csv_column(headers, p));
    let open_col = source
        .open_path
        .as_ref()
        .and_then(|p| resolve_csv_column(headers, p));
    let high_col = source
        .high_path
        .as_ref()
        .and_then(|p| resolve_csv_column(headers, p));
    let low_col = source
        .low_path
        .as_ref()
        .and_then(|p| resolve_csv_column(headers, p));
    let volume_col = source
        .volume_path
        .as_ref()
        .and_then(|p| resolve_csv_column(headers, p));

    let date_fmt = source.date_format.as_deref();

    records[1..]
        .iter()
        .filter_map(|row| {
            let close = row
                .get(close_col)
                .and_then(|s| parse_number_string(s, locale))?;
            let date = date_col
                .and_then(|c| row.get(c))
                .and_then(|s| parse_date(s, date_fmt));
            let open = open_col
                .and_then(|c| row.get(c))
                .and_then(|s| parse_number_string(s, locale));
            let high = high_col
                .and_then(|c| row.get(c))
                .and_then(|s| parse_number_string(s, locale));
            let low = low_col
                .and_then(|c| row.get(c))
                .and_then(|s| parse_number_string(s, locale));
            let volume = volume_col
                .and_then(|c| row.get(c))
                .and_then(|s| parse_number_string(s, locale));

            Some(ExtractedRow {
                date,
                close,
                open,
                high,
                low,
                volume,
            })
        })
        .collect()
}

// ─── JSON multi-row extraction ───────────────────────────────────────────────

fn extract_json_rows(
    body: &str,
    source: &CustomProviderSource,
    tctx: &TemplateContext<'_>,
    locale: Option<&str>,
) -> Result<Vec<ExtractedRow>, MarketDataError> {
    use jsonpath_rust::JsonPathQuery;

    let json: serde_json::Value = match serde_json::from_str(body) {
        Ok(j) => j,
        Err(_) => return Ok(Vec::new()),
    };

    let expand_path = |p: &str| {
        expand_template(p, tctx).map_err(|error| MarketDataError::ValidationFailed {
            message: error.to_string(),
        })
    };

    const MAX_JSON_ROWS: usize = 10_000;

    let price_path = expand_path(&source.price_path)?;
    let prices: Vec<serde_json::Value> = match json.clone().path(&price_path) {
        Ok(serde_json::Value::Array(arr)) => arr.into_iter().take(MAX_JSON_ROWS).collect(),
        Ok(val) => vec![val],
        Err(_) => return Ok(Vec::new()),
    };

    let dates: Vec<Option<String>> = source
        .date_path
        .as_ref()
        .map(|dp| {
            let dp = expand_path(dp)?;
            Ok::<Vec<Option<String>>, MarketDataError>(
                json.clone()
                    .path(&dp)
                    .ok()
                    .map(|v| match v {
                        serde_json::Value::Array(arr) => {
                            arr.into_iter().map(|v| json_val_to_string(&v)).collect()
                        }
                        other => vec![json_val_to_string(&other)],
                    })
                    .unwrap_or_default(),
            )
        })
        .transpose()?
        .unwrap_or_default();

    let open_path = source.open_path.as_deref().map(expand_path).transpose()?;
    let high_path = source.high_path.as_deref().map(expand_path).transpose()?;
    let low_path = source.low_path.as_deref().map(expand_path).transpose()?;
    let volume_path = source.volume_path.as_deref().map(expand_path).transpose()?;
    let opens = extract_json_f64_array(&json, open_path.as_deref(), locale);
    let highs = extract_json_f64_array(&json, high_path.as_deref(), locale);
    let lows = extract_json_f64_array(&json, low_path.as_deref(), locale);
    let volumes = extract_json_f64_array(&json, volume_path.as_deref(), locale);

    let date_fmt = source.date_format.as_deref();

    debug!(
        "extract_json_rows: {} prices, {} dates, {} volumes (pricePath={}, datePath={:?})",
        prices.len(),
        dates.len(),
        volumes.len(),
        source.price_path,
        source.date_path,
    );

    Ok(prices
        .into_iter()
        .enumerate()
        .filter_map(|(i, val)| {
            let close = json_val_to_f64(&val, locale)?;
            let date = dates
                .get(i)
                .and_then(|s| s.as_ref())
                .and_then(|s| parse_date(s, date_fmt));
            Some(ExtractedRow {
                date,
                close,
                open: opens.get(i).copied().flatten(),
                high: highs.get(i).copied().flatten(),
                low: lows.get(i).copied().flatten(),
                volume: volumes.get(i).copied().flatten(),
            })
        })
        .collect::<Vec<_>>())
}

fn extract_json_f64_array(
    json: &serde_json::Value,
    path: Option<&str>,
    locale: Option<&str>,
) -> Vec<Option<f64>> {
    use jsonpath_rust::JsonPathQuery;
    let Some(path) = path else {
        return Vec::new();
    };
    match json.clone().path(path) {
        Ok(serde_json::Value::Array(arr)) => arr
            .into_iter()
            .map(|v| json_val_to_f64(&v, locale))
            .collect(),
        Ok(val) => vec![json_val_to_f64(&val, locale)],
        Err(_) => Vec::new(),
    }
}

fn json_val_to_f64(val: &serde_json::Value, locale: Option<&str>) -> Option<f64> {
    match val {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::String(s) => parse_number_string(s, locale),
        _ => None,
    }
}

fn json_val_to_string(val: &serde_json::Value) -> Option<String> {
    match val {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Null => None,
        other => Some(other.to_string()),
    }
}

// ─── Extraction helpers ──────────────────────────────────────────────────────

fn extract_json_string(body: &str, path: &str) -> Option<String> {
    use jsonpath_rust::JsonPathQuery;
    let json: serde_json::Value = serde_json::from_str(body).ok()?;
    let result = json.path(path).ok()?;
    let first = match &result {
        serde_json::Value::Array(arr) => arr.first()?,
        other => other,
    };
    match first {
        serde_json::Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

// extract_html_value imported from crate::custom_provider::model
// parse_number_string imported from crate::custom_provider::service

#[cfg(test)]
mod tests {
    use super::*;
    use crate::custom_provider::model::HttpMethod;
    use std::borrow::Cow;
    use std::sync::Arc;
    use wealthfolio_market_data::{InstrumentId, ProviderOverrides, QuoteIdentifiers};

    fn ymd(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn json_source(price_path: &str) -> CustomProviderSource {
        CustomProviderSource {
            id: "test:historical".to_string(),
            provider_id: "test".to_string(),
            kind: "historical".to_string(),
            format: "json".to_string(),
            url: "https://example.test/prices".to_string(),
            price_path: price_path.to_string(),
            date_path: None,
            date_format: None,
            currency_path: None,
            factor: None,
            invert: None,
            locale: None,
            headers: None,
            method: HttpMethod::Get,
            body: None,
            open_path: None,
            high_path: None,
            low_path: None,
            volume_path: None,
            row_filter_column: None,
            row_filter_value: None,
            share_response: None,
            default_price: None,
            date_timezone: None,
        }
    }

    fn source_with_url(provider_id: &str, kind: &str, url: &str) -> CustomProviderSource {
        let mut source = json_source("$.price");
        source.id = format!("{provider_id}:{kind}");
        source.provider_id = provider_id.to_string();
        source.kind = kind.to_string();
        source.url = url.to_string();
        source
    }

    struct MockCustomProviderRepository {
        providers: Vec<crate::custom_provider::CustomProviderWithSources>,
    }

    #[async_trait::async_trait]
    impl CustomProviderRepository for MockCustomProviderRepository {
        fn get_all(
            &self,
        ) -> crate::errors::Result<Vec<crate::custom_provider::CustomProviderWithSources>> {
            Ok(self.providers.clone())
        }

        fn get_source_by_kind(
            &self,
            provider_code: &str,
            kind: &str,
        ) -> crate::errors::Result<Option<CustomProviderSource>> {
            Ok(self
                .providers
                .iter()
                .find(|provider| provider.id == provider_code)
                .and_then(|provider| provider.sources.iter().find(|source| source.kind == kind))
                .cloned())
        }

        async fn create(
            &self,
            _payload: &crate::custom_provider::NewCustomProvider,
        ) -> crate::errors::Result<crate::custom_provider::CustomProviderWithSources> {
            unreachable!("not used by custom scraper provider tests")
        }

        async fn update(
            &self,
            _provider_code: &str,
            _payload: &crate::custom_provider::UpdateCustomProvider,
        ) -> crate::errors::Result<crate::custom_provider::CustomProviderWithSources> {
            unreachable!("not used by custom scraper provider tests")
        }

        async fn delete(&self, _provider_code: &str) -> crate::errors::Result<()> {
            unreachable!("not used by custom scraper provider tests")
        }

        fn get_asset_count_for_provider(&self, _provider_code: &str) -> crate::errors::Result<i64> {
            Ok(0)
        }
    }

    struct MockSecretStore;

    impl SecretStore for MockSecretStore {
        fn set_secret(&self, _service: &str, _secret: &str) -> crate::errors::Result<()> {
            Ok(())
        }

        fn get_secret(&self, _service: &str) -> crate::errors::Result<Option<String>> {
            Ok(None)
        }

        fn delete_secret(&self, _service: &str) -> crate::errors::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn expand_url_uses_equity_identifier_isin_independently_from_symbol() {
        let context = QuoteContext {
            instrument: InstrumentId::Equity {
                ticker: Arc::from("LKPG"),
                mic: None,
            },
            identifiers: QuoteIdentifiers {
                isin: Some(Cow::Borrowed("SI0031101346")),
            },
            overrides: None,
            currency_hint: Some(Cow::Borrowed("EUR")),
            preferred_provider: None,
            bond_metadata: None,
            custom_provider_code: Some("local-exchange".to_string()),
        };

        let url = CustomScraperProvider::expand_url(
            "https://server/history/{ISIN}/{SYMBOL}/{FROM}/{TO}/json",
            "LKPG",
            Some(&context),
            Some("2026-03-13"),
            Some("2026-06-11"),
        );

        assert_eq!(
            url,
            "https://server/history/SI0031101346/LKPG/2026-03-13/2026-06-11/json"
        );
    }

    #[test]
    fn find_sources_includes_isin_only_general_sources() {
        let repo = Arc::new(MockCustomProviderRepository {
            providers: vec![
                crate::custom_provider::CustomProviderWithSources {
                    id: "isin-source".to_string(),
                    name: "ISIN Source".to_string(),
                    description: String::new(),
                    enabled: true,
                    priority: 1,
                    use_as_fallback: true,
                    sources: vec![source_with_url(
                        "isin-source",
                        "latest",
                        "https://example.test/quotes/{ISIN}",
                    )],
                },
                crate::custom_provider::CustomProviderWithSources {
                    id: "static-source".to_string(),
                    name: "Static Source".to_string(),
                    description: String::new(),
                    enabled: true,
                    priority: 2,
                    use_as_fallback: true,
                    sources: vec![source_with_url(
                        "static-source",
                        "latest",
                        "https://example.test/quotes/static",
                    )],
                },
            ],
        });
        let provider = CustomScraperProvider::new(repo, Arc::new(MockSecretStore));
        let context = QuoteContext {
            instrument: InstrumentId::Equity {
                ticker: Arc::from("LKPG"),
                mic: None,
            },
            identifiers: QuoteIdentifiers {
                isin: Some(Cow::Borrowed("SI0031101346")),
            },
            overrides: None,
            currency_hint: Some(Cow::Borrowed("EUR")),
            preferred_provider: None,
            bond_metadata: None,
            custom_provider_code: None,
        };

        let sources = provider.find_sources(&context, "latest").unwrap();

        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].provider_id, "isin-source");
        assert_eq!(sources[0].url, "https://example.test/quotes/{ISIN}");
    }

    #[test]
    fn find_sources_includes_body_only_identity_sources() {
        let mut body_source =
            source_with_url("body-source", "latest", "https://example.test/quotes");
        body_source.method = crate::custom_provider::HttpMethod::Post;
        body_source.body = Some(r#"{"isin":"{ISIN}"}"#.to_string());
        let repo = Arc::new(MockCustomProviderRepository {
            providers: vec![crate::custom_provider::CustomProviderWithSources {
                id: "body-source".to_string(),
                name: "Body Source".to_string(),
                description: String::new(),
                enabled: true,
                priority: 1,
                use_as_fallback: true,
                sources: vec![body_source],
            }],
        });
        let provider = CustomScraperProvider::new(repo, Arc::new(MockSecretStore));
        let context = QuoteContext {
            instrument: InstrumentId::Equity {
                ticker: Arc::from("LKPG"),
                mic: None,
            },
            identifiers: QuoteIdentifiers {
                isin: Some(Cow::Borrowed("SI0031101346")),
            },
            overrides: None,
            currency_hint: Some(Cow::Borrowed("EUR")),
            preferred_provider: None,
            bond_metadata: None,
            custom_provider_code: None,
        };

        let sources = provider.find_sources(&context, "latest").unwrap();

        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].provider_id, "body-source");
    }

    fn provider_with_scope(
        code: &str,
        use_as_fallback: bool,
        url: &str,
    ) -> crate::custom_provider::CustomProviderWithSources {
        crate::custom_provider::CustomProviderWithSources {
            id: code.to_string(),
            name: code.to_string(),
            description: String::new(),
            enabled: true,
            priority: 1,
            use_as_fallback,
            sources: vec![
                source_with_url(code, "latest", url),
                source_with_url(code, "historical", url),
            ],
        }
    }

    fn equity_context(custom_provider_code: Option<&str>) -> QuoteContext {
        QuoteContext {
            instrument: InstrumentId::Equity {
                ticker: Arc::from("AAPL"),
                mic: None,
            },
            identifiers: QuoteIdentifiers {
                isin: Some(Cow::Borrowed("US0378331005")),
            },
            overrides: None,
            currency_hint: Some(Cow::Borrowed("USD")),
            preferred_provider: custom_provider_code.map(|_| Cow::Borrowed("CUSTOM_SCRAPER")),
            bond_metadata: None,
            custom_provider_code: custom_provider_code.map(str::to_string),
        }
    }

    #[test]
    fn find_sources_skips_assigned_only_providers_for_unassigned_assets() {
        let repo = Arc::new(MockCustomProviderRepository {
            providers: vec![
                provider_with_scope("private-fund", false, "https://fund.test/nav/{ISIN}"),
                provider_with_scope("general", true, "https://general.test/{SYMBOL}"),
            ],
        });
        let provider = CustomScraperProvider::new(repo, Arc::new(MockSecretStore));

        let sources = provider
            .find_sources(&equity_context(None), "latest")
            .unwrap();

        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].provider_id, "general");
    }

    #[test]
    fn find_sources_uses_assigned_only_provider_for_its_assigned_asset() {
        let repo = Arc::new(MockCustomProviderRepository {
            providers: vec![provider_with_scope(
                "private-fund",
                false,
                "https://fund.test/nav/{ISIN}",
            )],
        });
        let provider = CustomScraperProvider::new(repo, Arc::new(MockSecretStore));

        let sources = provider
            .find_sources(&equity_context(Some("private-fund")), "historical")
            .unwrap();

        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].provider_id, "private-fund");
    }

    #[test]
    fn find_sources_explains_a_missing_assigned_provider() {
        let repo = Arc::new(MockCustomProviderRepository { providers: vec![] });
        let provider = CustomScraperProvider::new(repo, Arc::new(MockSecretStore));

        let error = provider
            .find_sources(&equity_context(Some("deleted-fund")), "latest")
            .unwrap_err();

        assert!(error
            .to_string()
            .contains("'deleted-fund' is disabled, deleted, or has no 'latest' source"));
    }

    #[tokio::test]
    async fn latest_quotes_share_one_csv_download_and_keep_asset_rows() {
        use std::io::{Read as _, Write as _};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 1024];
            let bytes_read = stream.read(&mut request).unwrap();
            assert!(
                String::from_utf8_lossy(&request[..bytes_read]).starts_with("GET /bhavcopy.csv ")
            );
            let body = concat!(
                "SYMBOL, SERIES, DATE1, OPEN_PRICE, HIGH_PRICE, LOW_PRICE, CLOSE_PRICE, TTL_TRD_QNTY\n",
                "360ONE, EQ, 02-Jan-2024, 1230.00, 1250.00, 1220.00, 1240.00, 100\n",
                "SGBAUG28V, GB, 02-Jan-2024, 6286.42, 6332.00, 6286.42, 6328.36, 887\n",
                "SGBAPR28I, GB, 02-Jan-2024, 6450.00, 6450.00, 6405.00, 6423.78, 89\n",
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/csv\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            std::thread::sleep(Duration::from_millis(50));
            stream.write_all(response.as_bytes()).unwrap();
        });

        let mut source =
            source_with_url("nse", "latest", &format!("http://{address}/bhavcopy.csv"));
        source.format = "csv".to_string();
        source.price_path = "CLOSE_PRICE".to_string();
        source.date_path = Some("DATE1".to_string());
        source.date_format = Some("%d-%b-%Y".to_string());
        source.date_timezone = Some("Asia/Kolkata".to_string());
        source.open_path = Some("OPEN_PRICE".to_string());
        source.high_path = Some("HIGH_PRICE".to_string());
        source.low_path = Some("LOW_PRICE".to_string());
        source.volume_path = Some("TTL_TRD_QNTY".to_string());
        source.row_filter_column = Some("SYMBOL".to_string());
        source.row_filter_value = Some("{SYMBOL}".to_string());
        source.share_response = Some(true);
        let mut config = provider_with_scope("nse", false, "http://unused.test");
        config.sources = vec![source];
        let repo = Arc::new(MockCustomProviderRepository {
            providers: vec![config],
        });
        let provider = CustomScraperProvider::new(repo, Arc::new(MockSecretStore));
        let mut context = equity_context(Some("nse"));
        context.instrument = InstrumentId::Equity {
            ticker: Arc::from("SGBAUG28V"),
            mic: None,
        };
        context.identifiers.isin = None;
        context.currency_hint = Some(Cow::Borrowed("INR"));
        let instrument = ProviderInstrument::EquitySymbol {
            symbol: Arc::from("SGBAUG28V"),
        };

        let mut second_context = equity_context(Some("nse"));
        second_context.instrument = InstrumentId::Equity {
            ticker: Arc::from("SGBAPR28I"),
            mic: None,
        };
        second_context.identifiers.isin = None;
        second_context.currency_hint = Some(Cow::Borrowed("INR"));
        let second_instrument = ProviderInstrument::EquitySymbol {
            symbol: Arc::from("SGBAPR28I"),
        };

        let (first_result, second_result) = tokio::join!(
            provider.get_latest_quote(&context, instrument),
            provider.get_latest_quote(&second_context, second_instrument)
        );
        let quote = first_result.unwrap();
        let second_quote = second_result.unwrap();
        server.join().unwrap();

        assert_eq!(quote.close, Decimal::new(632836, 2));
        assert_eq!(quote.open, Some(Decimal::new(628642, 2)));
        assert_eq!(quote.high, Some(Decimal::new(6332, 0)));
        assert_eq!(quote.low, Some(Decimal::new(628642, 2)));
        assert_eq!(quote.volume, Some(Decimal::new(887, 0)));
        assert_eq!(quote.currency, "INR");
        assert_eq!(quote.timestamp.date_naive(), ymd(2024, 1, 2));
        assert_eq!(second_quote.close, Decimal::new(642378, 2));
        assert_eq!(second_quote.currency, "INR");
        assert_eq!(second_quote.timestamp.date_naive(), ymd(2024, 1, 2));
    }

    /// Serves `responses` in order, one per connection, and records each
    /// request's path. A request past the last finds no server.
    fn serve_in_order(
        responses: Vec<(u16, String)>,
    ) -> (std::net::SocketAddr, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{Read as _, Write as _};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut paths = Vec::new();
            for (status, body) in responses {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0; 2048];
                let bytes_read = stream.read(&mut request).unwrap();
                let request = String::from_utf8_lossy(&request[..bytes_read]).to_string();
                paths.push(
                    request
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or_default()
                        .to_string(),
                );
                let reason = if status == 200 { "OK" } else { "Not Found" };
                let response = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: text/csv\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                std::thread::sleep(Duration::from_millis(30));
                stream.write_all(response.as_bytes()).unwrap();
            }
            paths
        });
        (address, server)
    }

    fn nse_daily_source(address: std::net::SocketAddr) -> CustomProviderSource {
        let mut source = source_with_url(
            "nse",
            "latest",
            &format!("http://{address}/sec_bhavdata_full_{{TODAY:%d%m%Y}}.csv"),
        );
        source.format = "csv".to_string();
        source.price_path = "CLOSE_PRICE".to_string();
        source.date_path = Some("DATE1".to_string());
        source.date_format = Some("%d-%b-%Y".to_string());
        source.date_timezone = Some("Asia/Kolkata".to_string());
        source.row_filter_column = Some("SYMBOL".to_string());
        source.row_filter_value = Some("{SYMBOL}".to_string());
        source.share_response = Some(true);
        source
    }

    fn sgb_request(symbol: &str) -> (QuoteContext, ProviderInstrument) {
        let mut context = equity_context(Some("nse"));
        context.instrument = InstrumentId::Equity {
            ticker: Arc::from(symbol),
            mic: None,
        };
        context.identifiers.isin = None;
        context.currency_hint = Some(Cow::Borrowed("INR"));
        let instrument = ProviderInstrument::EquitySymbol {
            symbol: Arc::from(symbol),
        };
        (context, instrument)
    }

    fn provider_for(source: CustomProviderSource) -> CustomScraperProvider {
        let mut config = provider_with_scope("nse", false, "http://unused.test");
        config.sources = vec![source];
        let repo = Arc::new(MockCustomProviderRepository {
            providers: vec![config],
        });
        CustomScraperProvider::new(repo, Arc::new(MockSecretStore))
    }

    /// Before NSE publishes the day's bhavcopy, a latest sync steps back to
    /// the day before. Holdings syncing together ask for each file once, and
    /// a second sync asks for nothing: the missing file and the found one
    /// are both remembered.
    #[tokio::test]
    async fn latest_today_file_steps_back_once_and_is_not_fetched_again() {
        let today = Utc::now().date_naive();
        let yesterday = today - chrono::Duration::days(1);
        let file = |day: NaiveDate| format!("/sec_bhavdata_full_{}.csv", day.format("%d%m%Y"));
        let csv = format!(
            "SYMBOL, SERIES, DATE1, CLOSE_PRICE\nSGBAUG28V, GB, {d}, 6328.36\nSGBAPR28I, GB, {d}, 6423.78\n",
            d = yesterday.format("%d-%b-%Y")
        );
        let (address, server) = serve_in_order(vec![(404, String::new()), (200, csv)]);
        let provider = provider_for(nse_daily_source(address));

        let (first_context, first_instrument) = sgb_request("SGBAUG28V");
        let (second_context, second_instrument) = sgb_request("SGBAPR28I");
        let (first, second) = tokio::join!(
            provider.get_latest_quote(&first_context, first_instrument),
            provider.get_latest_quote(&second_context, second_instrument)
        );
        let first = first.unwrap();
        let second = second.unwrap();
        assert_eq!(first.close, Decimal::new(632836, 2));
        assert_eq!(first.timestamp.date_naive(), yesterday);
        assert_eq!(second.close, Decimal::new(642378, 2));

        // The server is gone: this succeeds only with no request.
        let paths = server.join().unwrap();
        assert_eq!(paths, vec![file(today), file(yesterday)]);
        let (again_context, again_instrument) = sgb_request("SGBAUG28V");
        let again = provider
            .get_latest_quote(&again_context, again_instrument)
            .await
            .unwrap();
        assert_eq!(again.close, Decimal::new(632836, 2));
    }

    /// With no file for today or the five days before it, the sync reports
    /// the 404 after six requests, and does not repeat them.
    #[tokio::test]
    async fn latest_today_file_gives_up_after_five_earlier_days() {
        let today = Utc::now().date_naive();
        let (address, server) = serve_in_order(vec![(404, String::new()); 6]);
        let provider = provider_for(nse_daily_source(address));

        let (context, instrument) = sgb_request("SGBAUG28V");
        let error = provider
            .get_latest_quote(&context, instrument)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("404"), "{error}");
        let paths = server.join().unwrap();
        let expected: Vec<String> = (0..=5)
            .map(|offset| {
                format!(
                    "/sec_bhavdata_full_{}.csv",
                    (today - chrono::Duration::days(offset)).format("%d%m%Y")
                )
            })
            .collect();
        assert_eq!(paths, expected);

        let (context, instrument) = sgb_request("SGBAUG28V");
        let error = provider
            .get_latest_quote(&context, instrument)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("404"), "{error}");
    }

    /// A URL without `{TODAY}` is asked once, and a 404 is reported as before.
    #[tokio::test]
    async fn latest_fixed_url_is_not_stepped_back() {
        let (address, server) = serve_in_order(vec![(404, String::new())]);
        let mut source = nse_daily_source(address);
        source.url = format!("http://{address}/bhavcopy.csv");
        let provider = provider_for(source);

        let (context, instrument) = sgb_request("SGBAUG28V");
        let error = provider
            .get_latest_quote(&context, instrument)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("404"), "{error}");
        assert_eq!(server.join().unwrap(), vec!["/bhavcopy.csv".to_string()]);
    }

    #[tokio::test]
    async fn leftover_custom_code_under_another_provider_sends_no_request() {
        // The security now prefers Yahoo but its config still carries the old code.
        let repo = Arc::new(MockCustomProviderRepository {
            providers: vec![provider_with_scope(
                "private-fund",
                false,
                "http://127.0.0.1:9/nav/{SYMBOL}",
            )],
        });
        let provider = CustomScraperProvider::new(repo, Arc::new(MockSecretStore));
        let mut context = equity_context(Some("private-fund"));
        context.preferred_provider = Some(Cow::Borrowed("YAHOO"));
        let instrument = ProviderInstrument::EquitySymbol {
            symbol: Arc::from("AAPL"),
        };

        let latest = provider
            .get_latest_quote(&context, instrument)
            .await
            .unwrap_err();

        assert!(matches!(latest, MarketDataError::NotSupported { .. }));
    }

    #[tokio::test]
    async fn assigned_only_provider_sends_no_request_for_unassigned_assets() {
        // Port 9 (discard) is never served here: any request would fail with a network
        // error instead of the NotSupported that proves no source was tried.
        let repo = Arc::new(MockCustomProviderRepository {
            providers: vec![provider_with_scope(
                "private-fund",
                false,
                "http://127.0.0.1:9/nav/{SYMBOL}",
            )],
        });
        let provider = CustomScraperProvider::new(repo, Arc::new(MockSecretStore));
        let context = equity_context(None);
        let instrument = ProviderInstrument::EquitySymbol {
            symbol: Arc::from("AAPL"),
        };

        let latest = provider
            .get_latest_quote(&context, instrument.clone())
            .await
            .unwrap_err();
        let history = provider
            .get_historical_quotes(&context, instrument, Utc::now(), Utc::now())
            .await
            .unwrap_err();

        assert!(matches!(latest, MarketDataError::NotSupported { .. }));
        assert!(matches!(history, MarketDataError::NotSupported { .. }));
    }

    #[test]
    fn resolve_symbol_uses_legacy_bond_custom_provider_mapping() {
        let overrides = ProviderOverrides::from_json(&serde_json::json!({
            "CUSTOM:single-point": {
                "type": "bond_isin",
                "symbol": "SWB:US744330AA93"
            }
        }))
        .unwrap();
        let context = QuoteContext {
            instrument: InstrumentId::Bond {
                isin: Arc::from("US744330AA93"),
            },
            identifiers: Default::default(),
            overrides: Some(overrides),
            currency_hint: Some(Cow::Borrowed("USD")),
            preferred_provider: Some(Cow::Borrowed("CUSTOM_SCRAPER")),
            bond_metadata: None,
            custom_provider_code: Some("single-point".to_string()),
        };
        let source = CustomProviderSource {
            id: "source-1".to_string(),
            provider_id: "single-point".to_string(),
            kind: "latest".to_string(),
            format: "json".to_string(),
            url: "https://example.test/?ticker={SYMBOL}".to_string(),
            price_path: "$.price".to_string(),
            date_path: None,
            date_format: None,
            currency_path: None,
            factor: None,
            invert: None,
            locale: None,
            headers: None,
            method: HttpMethod::Get,
            body: None,
            open_path: None,
            high_path: None,
            low_path: None,
            volume_path: None,
            row_filter_column: None,
            row_filter_value: None,
            share_response: None,
            default_price: None,
            date_timezone: None,
        };

        assert_eq!(
            CustomScraperProvider::resolve_symbol(&context, &source, "US744330AA93"),
            "SWB:US744330AA93"
        );
    }

    #[test]
    fn extract_json_rows_expands_historical_date_placeholders() {
        let body = r#"{
            "series": {
                "2026-01-01": [{ "date": "2026-01-01", "close": "10.50", "open": "10.00" }],
                "2026-02-01": [{ "date": "2026-02-01", "close": "12.50", "open": "12.00" }]
            },
            "meta": {
                "currencyByTo": { "2026-02-01": "CAD" }
            }
        }"#;
        let mut source = json_source("$.series.{TO}[*].close");
        source.date_path = Some("$.series.{TO}[*].date".to_string());
        source.open_path = Some("$.series.{TO}[*].open".to_string());
        source.currency_path = Some("$.meta.currencyByTo.{TO}".to_string());
        let tctx = TemplateContext {
            symbol: "ABC",
            currency: "USD",
            isin: None,
            mic: None,
            from: Some("2026-01-01"),
            to: Some("2026-02-01"),
            today: None,
        };

        let rows = extract_json_rows(body, &source, &tctx, None).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].date, Some(ymd(2026, 2, 1)));
        assert_eq!(rows[0].close, 12.5);
        assert_eq!(rows[0].open, Some(12.0));

        let currency = resolve_currency(&source, body, &tctx).unwrap();
        assert_eq!(currency, "CAD");
    }

    #[test]
    fn extract_json_rows_supports_unicode_keys() {
        let body = r#"[
            { "净值日期": "2026-07-10T00:00:00.000", "单位净值": 1.4018 },
            { "净值日期": "2026-07-11T00:00:00.000", "单位净值": 1.4026 }
        ]"#;
        let mut source = json_source(r#"$[*]["单位净值"]"#);
        source.date_path = Some(r#"$[*]["净值日期"]"#.to_string());
        let tctx = TemplateContext {
            symbol: "001097",
            currency: "CNY",
            isin: None,
            mic: None,
            from: None,
            to: None,
            today: None,
        };

        let rows = extract_json_rows(body, &source, &tctx, None).unwrap();

        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].date, Some(ymd(2026, 7, 10)));
        assert_eq!(rows[0].close, 1.4018);
        assert_eq!(rows[1].date, Some(ymd(2026, 7, 11)));
        assert_eq!(rows[1].close, 1.4026);
    }

    #[test]
    fn json_mapping_paths_reuse_request_identity_context() {
        let body = r#"{
            "US0378331005": {
                "XNAS": { "price": 123.45, "currency": "USD" }
            }
        }"#;
        let mut source = json_source("$.{ISIN}.{MIC}.price");
        source.currency_path = Some("$.{ISIN}.{MIC}.currency".to_string());
        let tctx = TemplateContext {
            symbol: "AAPL",
            currency: "CAD",
            isin: Some("US0378331005"),
            mic: Some("XNAS"),
            from: None,
            to: None,
            today: None,
        };

        let rows = extract_json_rows(body, &source, &tctx, None).unwrap();
        let currency = resolve_currency(&source, body, &tctx).unwrap();

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].close, 123.45);
        assert_eq!(currency, "USD");
    }

    #[test]
    fn extract_csv_rows_selects_only_the_requested_sgb() {
        let body = concat!(
            "SYMBOL, SERIES, DATE1, OPEN_PRICE, HIGH_PRICE, LOW_PRICE, CLOSE_PRICE, TTL_TRD_QNTY\n",
            "360ONE, EQ, 02-Jan-2024, 1230.00, 1250.00, 1220.00, 1240.00, 100\n",
            "SGBAUG28V, GB, 02-Jan-2024, 6286.42, 6332.00, 6286.42, 6328.36, 887\n",
        );
        let mut source = json_source("CLOSE_PRICE");
        source.format = "csv".to_string();
        source.date_path = Some("DATE1".to_string());
        source.date_format = Some("%d-%b-%Y".to_string());
        source.open_path = Some("OPEN_PRICE".to_string());
        source.high_path = Some("HIGH_PRICE".to_string());
        source.low_path = Some("LOW_PRICE".to_string());
        source.volume_path = Some("TTL_TRD_QNTY".to_string());

        let rows = extract_csv_rows(body, &source, None, Some(("SYMBOL", " sgbaug28v ")));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].date, Some(ymd(2024, 1, 2)));
        assert_eq!(rows[0].close, 6328.36);
        assert_eq!(rows[0].open, Some(6286.42));
        assert_eq!(rows[0].high, Some(6332.0));
        assert_eq!(rows[0].low, Some(6286.42));
        assert_eq!(rows[0].volume, Some(887.0));

        assert!(extract_csv_rows(body, &source, None, Some(("SYMBOL", "MISSING"))).is_empty());
        assert_eq!(extract_csv_rows(body, &source, None, None).len(), 2);
    }

    #[test]
    fn parse_date_iso_date_only() {
        assert_eq!(parse_date("2026-03-30", None), Some(ymd(2026, 3, 30)));
    }

    #[test]
    fn parse_date_iso_datetime_with_z() {
        assert_eq!(
            parse_date("2026-03-30T12:00:00Z", None),
            Some(ymd(2026, 3, 30))
        );
    }

    #[test]
    fn parse_date_iso_datetime_with_offset() {
        assert_eq!(
            parse_date("2026-04-03T07:39:00+00:00", None),
            Some(ymd(2026, 4, 3))
        );
    }

    #[test]
    fn parse_date_iso_datetime_preserves_local_date() {
        // 23:00 local on Apr 3 (UTC-05:00) is Apr 4 in UTC — we want the source's local date.
        assert_eq!(
            parse_date("2026-04-03T23:00:00-05:00", None),
            Some(ymd(2026, 4, 3))
        );
    }

    #[test]
    fn parse_date_iso_datetime_with_fractional_seconds() {
        assert_eq!(
            parse_date("2026-03-30T12:00:00.123Z", None),
            Some(ymd(2026, 3, 30))
        );
    }

    #[test]
    fn parse_date_iso_datetime_naive() {
        assert_eq!(
            parse_date("2026-03-30T12:00:00", None),
            Some(ymd(2026, 3, 30))
        );
    }

    #[test]
    fn parse_date_unix_seconds() {
        // 2024-04-01 00:00:00 UTC
        assert_eq!(parse_date("1711929600", None), Some(ymd(2024, 4, 1)));
    }

    #[test]
    fn parse_date_unix_millis() {
        assert_eq!(parse_date("1711929600000", None), Some(ymd(2024, 4, 1)));
    }

    #[test]
    fn parse_date_excel_serial() {
        // Excel day serial 45383 → 2024-04-01 (1899-12-30 + 45383 days)
        assert_eq!(parse_date("45383", None), Some(ymd(2024, 4, 1)));
    }

    #[test]
    fn parse_date_explicit_format() {
        assert_eq!(
            parse_date("2026-04-03T07:39:00+00:00", Some("%Y-%m-%dT%H:%M:%S%:z")),
            Some(ymd(2026, 4, 3))
        );
    }

    #[test]
    fn parse_date_empty_and_garbage() {
        assert_eq!(parse_date("", None), None);
        assert_eq!(parse_date("   ", None), None);
        assert_eq!(parse_date("not a date", None), None);
    }

    #[test]
    fn quote_page_history_rows_are_pinned() {
        // Same fixture as the custom provider detection tests: the history
        // table mixes closed and unclosed cells, a responsive date cell, a
        // dividend row and &nbsp; before the currency.
        let body = include_str!("../custom_provider/quote_page_fixture.html");
        let mut source = json_source("1:4");
        source.format = "html_table".to_string();
        source.date_path = Some("1:0".to_string());
        source.open_path = Some("1:1".to_string());
        source.high_path = Some("1:2".to_string());
        source.low_path = Some("1:3".to_string());
        source.volume_path = Some("1:5".to_string());

        let rows: Vec<_> = extract_table_rows(body, &source, Some("de-DE"))
            .into_iter()
            .map(|r| (r.date, r.open, r.high, r.low, r.close, r.volume))
            .collect();

        assert_eq!(
            rows,
            [
                (
                    Some(ymd(2026, 11, 4)),
                    Some(122.0),
                    Some(125.1),
                    Some(122.8),
                    123.45,
                    Some(1_234_567.0)
                ),
                (
                    Some(ymd(2026, 11, 3)),
                    Some(121.1),
                    Some(122.5),
                    Some(120.9),
                    122.2,
                    Some(987_654.0)
                ),
                (
                    Some(ymd(2026, 10, 31)),
                    Some(119.0),
                    Some(121.4),
                    Some(118.75),
                    121.0,
                    None
                ),
            ]
        );
    }
}
