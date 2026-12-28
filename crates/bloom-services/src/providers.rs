use std::sync::Arc;

use bloom_jellyfin::JellyfinAdapter;
use bloom_models::provider::ProviderAdapter;
use bloom_silo::SiloProviderAdapter;

/// Every kind of server Bloom knows, for [`AuthOptions::adapters`](crate::AuthOptions).
pub fn adapters() -> Vec<Arc<dyn ProviderAdapter>> {
    vec![Arc::new(JellyfinAdapter), Arc::new(SiloProviderAdapter::default())]
}
