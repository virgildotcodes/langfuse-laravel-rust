use std::future::{self, Future};
use std::sync::Arc;

use opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceRequest;
use opentelemetry_proto::transform::common::tonic::ResourceAttributesWithSchema;
use opentelemetry_proto::transform::trace::tonic::group_spans_by_resource_and_scope;
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::error::OTelSdkResult;
use opentelemetry_sdk::trace::{SpanData, SpanExporter};
use prost::Message;

use super::report::Tally;
use super::transport::Transport;

/// Sends batches of finished observations to Langfuse as OTLP/HTTP protobuf.
#[derive(Debug)]
pub(crate) struct LangfuseSpanExporter {
    transport: Transport,
    resource: ResourceAttributesWithSchema,
    tally: Arc<Tally>,
}

impl LangfuseSpanExporter {
    pub(crate) fn new(transport: Transport, tally: Arc<Tally>) -> Self {
        Self {
            transport,
            resource: ResourceAttributesWithSchema::default(),
            tally,
        }
    }
}

impl SpanExporter for LangfuseSpanExporter {
    fn export(&self, batch: Vec<SpanData>) -> impl Future<Output = OTelSdkResult> + Send {
        let observations = batch.len();
        let request = ExportTraceServiceRequest {
            resource_spans: group_spans_by_resource_and_scope(batch, &self.resource),
        };

        match self.transport.send(request.encode_to_vec()) {
            Ok(()) => self.tally.sent(observations),
            Err(error) => {
                tracing::warn!(target: "langfuse", "{observations} observations couldn't be exported to Langfuse: {error}");
                self.tally.failed(observations);
            }
        }

        // Failures are logged and counted above; an error here would only make the processor log
        // them again, at error level.
        future::ready(Ok(()))
    }

    fn set_resource(&mut self, resource: &Resource) {
        self.resource = resource.into();
    }
}
