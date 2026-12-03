use laravel::config::{Config, Env};
use laravel::container::{Container, Inject, Registrar};
use laravel::foundation::ServiceProvider;
use laravel::time::ToSpan;
use serde_json::Value;

use crate::client::Langfuse;
use crate::config::LangfuseConfig;
use crate::error::Error;
use crate::mask::Mask;

/// Registers Langfuse with an application:
/// `providers.add(LangfuseServiceProvider::default())`.
#[derive(Debug, Default)]
pub struct LangfuseServiceProvider {
    mask: Mask,
}

impl LangfuseServiceProvider {
    /// Rewrites every input, output and metadata payload before it's exported, such as to redact
    /// personal data: `LangfuseServiceProvider::default().mask(|payload| redact(payload))`.
    ///
    /// Metadata reaches the mask as one object of all an observation's metadata, trace metadata
    /// as another and a score's metadata as a third; score comments and values aren't masked. If
    /// the mask panics, the payload is exported as `<fully masked due to failed mask function>`
    /// instead. Metadata stays an object: a mask result that isn't one, such as that fallback, is
    /// exported as the metadata key `masked`.
    pub fn mask(mut self, mask: impl Fn(Value) -> Value + Send + Sync + 'static) -> Self {
        self.mask = Mask::new(mask);
        self
    }
}

/// Sends what the server or worker has recorded so far, and everything left when it stops. It
/// never starts sending, so a process that records nothing sends nothing.
async fn flush(langfuse: Inject<Langfuse>) {
    langfuse.flush().await;
}

impl ServiceProvider for LangfuseServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        let mask = self.mask.clone();
        app.singleton(move |app| {
            let mask = mask.clone();
            async move {
                let config = app.config();
                Ok(Langfuse::new(
                    config.section::<LangfuseConfig>().clone(),
                    config.app.name.clone(),
                    mask,
                ))
            }
        });

        if app.config().section::<LangfuseConfig>().is_tracing_enabled() {
            app.ticks()
                .every(30.seconds(), flush)
                .name("langfuse:flush")
                .run_on_shutdown();
        }
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        let config = app.config();
        let settings = config.section::<LangfuseConfig>();
        if !settings.has_keys() {
            return Ok(());
        }

        let problems = settings.problems(&config.cache);

        if problems.is_empty() {
            Ok(())
        } else {
            Err(Error::InvalidConfig(problems).into())
        }
    }
}
