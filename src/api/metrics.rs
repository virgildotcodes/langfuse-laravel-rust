use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::ApiClient;
use crate::error::Error;

/// The project's metrics, from `langfuse.api().metrics()`: counts, costs, latencies and scores
/// aggregated by Langfuse's v2 metrics API, which has no delay. Like every read, it needs both
/// keys and the application's context, such as a request, command or job.
///
/// ```no_run
/// # async fn example(langfuse: &langfuse::Langfuse, from: laravel::time::Timestamp, to: laravel::time::Timestamp) -> Result<(), langfuse::Error> {
/// use langfuse::MetricsQuery;
///
/// let query = MetricsQuery::new("observations", from, to)
///     .metric("totalCost", "sum")
///     .dimension("providedModelName");
/// for row in langfuse.api().metrics().query(query).await? {
///     println!("{:?} cost {:?}", row.get("providedModelName"), row.get("sum_totalCost"));
/// }
/// # Ok(()) }
/// ```
#[derive(Debug, Clone, Copy)]
pub struct Metrics<'a> {
    api: Option<&'a ApiClient>,
}

#[derive(Deserialize)]
struct MetricRows {
    data: Vec<Map<String, Value>>,
}

impl<'a> Metrics<'a> {
    pub(crate) fn new(api: Option<&'a ApiClient>) -> Self {
        Self { api }
    }

    /// The rows of the query's metrics, one per combination of its dimensions and time buckets.
    /// Each row holds the dimensions by field name and the metrics as `{aggregation}_{measure}`,
    /// such as `sum_totalCost`, as Langfuse sent them.
    ///
    /// # Errors
    ///
    /// [`Error::ApiDisabled`] without both keys or in [`Langfuse::fake`](crate::Langfuse::fake),
    /// [`Error::OutsideApplication`] outside the application, and [`Error::Api`] when Langfuse
    /// can't be reached, rejects the query, such as an unknown measure or a dimension the view
    /// doesn't have, or fails, after up to 3 attempts within `LANGFUSE_TIMEOUT`.
    pub async fn query(&self, query: MetricsQuery) -> Result<Vec<Map<String, Value>>, Error> {
        let api = ApiClient::usable(self.api)?;
        // Every part of the query is a string, number, timestamp or JSON value, which serialize.
        let query = serde_json::to_string(&query).expect("a metrics query is JSON");
        let rows: MetricRows = api
            .get("/api/public/v2/metrics")
            .query([("query", query)])
            .await?
            .json()?;

        Ok(rows.data)
    }
}

/// What [`Metrics::query`] aggregates: one or more metrics of a view, such as `observations` or
/// `scores-numeric`, in a time range, grouped by dimensions. Views, measures, aggregations and
/// dimensions are named as Langfuse's metrics API names them, and Langfuse checks them, as they
/// differ between its versions.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[must_use = "a query does nothing until it's passed to `Metrics::query`"]
pub struct MetricsQuery {
    view: String,
    metrics: Vec<Metric>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    dimensions: Vec<Dimension>,
    #[serde(skip_serializing_if = "Option::is_none")]
    filters: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    time_dimension: Option<TimeDimension>,
    from_timestamp: Timestamp,
    to_timestamp: Timestamp,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    order_by: Vec<Order>,
    #[serde(skip_serializing_if = "Config::is_empty")]
    config: Config,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct Metric {
    measure: String,
    aggregation: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct Dimension {
    field: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct TimeDimension {
    granularity: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct Order {
    field: String,
    direction: String,
}

// Langfuse names the row limit in snake case, unlike the rest of the query.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
struct Config {
    #[serde(skip_serializing_if = "Option::is_none")]
    bins: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    row_limit: Option<u32>,
}

impl Config {
    fn is_empty(&self) -> bool {
        self.bins.is_none() && self.row_limit.is_none()
    }
}

impl MetricsQuery {
    /// A query of the view `view`, such as `observations`, `scores-numeric`, `scores-boolean`,
    /// `scores-categorical` or `billable-units`, from `from` until `to`. It needs at least one
    /// [`metric`](Self::metric).
    pub fn new(view: impl Into<String>, from: Timestamp, to: Timestamp) -> Self {
        Self {
            view: view.into(),
            metrics: Vec::new(),
            dimensions: Vec::new(),
            filters: None,
            time_dimension: None,
            from_timestamp: from,
            to_timestamp: to,
            order_by: Vec::new(),
            config: Config::default(),
        }
    }

    /// Aggregate the measure `measure`, such as `count`, `totalCost` or `latency`, with
    /// `aggregation`: `sum`, `avg`, `count`, `max`, `min`, `p50`, `p75`, `p90`, `p95`, `p99` or
    /// `histogram`. Each call adds a metric.
    pub fn metric(mut self, measure: impl Into<String>, aggregation: impl Into<String>) -> Self {
        self.metrics.push(Metric {
            measure: measure.into(),
            aggregation: aggregation.into(),
        });
        self
    }

    /// Group the rows by the field `field`, such as `name` or `environment`. Each call adds a
    /// dimension.
    pub fn dimension(mut self, field: impl Into<String>) -> Self {
        self.dimensions.push(Dimension { field: field.into() });
        self
    }

    /// Only aggregate what matches Langfuse's filter conditions, a JSON array of conditions.
    pub fn filters(mut self, conditions: Value) -> Self {
        self.filters = Some(conditions);
        self
    }

    /// Group the rows by time, in buckets of `granularity`: `auto`, `minute`, `hour`, `day`,
    /// `week` or `month`.
    pub fn time_dimension(mut self, granularity: impl Into<String>) -> Self {
        self.time_dimension = Some(TimeDimension {
            granularity: granularity.into(),
        });
        self
    }

    /// Order the rows by the field `field`, such as a dimension or `sum_totalCost`, in
    /// `direction`, `asc` or `desc`. Each call adds an order, applied after the ones before it.
    pub fn order_by(mut self, field: impl Into<String>, direction: impl Into<String>) -> Self {
        self.order_by.push(Order {
            field: field.into(),
            direction: direction.into(),
        });
        self
    }

    /// Split each `histogram` metric into this many bins, from 1 to 100.
    pub fn bins(mut self, bins: u32) -> Self {
        self.config.bins = Some(bins);
        self
    }

    /// Return at most this many rows, up to 1000.
    pub fn row_limit(mut self, row_limit: u32) -> Self {
        self.config.row_limit = Some(row_limit);
        self
    }
}
