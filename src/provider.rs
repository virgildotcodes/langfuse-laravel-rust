use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;

use crate::client::Langfuse;
use crate::config::LangfuseConfig;
use crate::error::Error;

/// Registers Langfuse with an application:
/// `providers.add(LangfuseServiceProvider::default())`.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct LangfuseServiceProvider {}

impl ServiceProvider for LangfuseServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.singleton(async |app| {
            let config = app.config();
            Ok(Langfuse::new(
                config.section::<LangfuseConfig>().clone(),
                config.app.name.clone(),
            ))
        });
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
