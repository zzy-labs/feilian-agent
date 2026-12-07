//! IM platform adapters and daemon router (`M4` Feishu long connection, `M5` Telegram long polling).

pub mod adapter;
pub mod chunking;
pub mod error;
pub mod feishu;
pub mod pairing;
pub mod router;
pub mod telegram;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use feilian_config::{resolve_feishu, resolve_telegram};
use tokio::sync::watch;

use crate::adapter::{AdapterMap, PlatformId};
use crate::error::Result;
use crate::feishu::FeishuAdapter;
use crate::router::ImRouter;
use crate::telegram::TelegramAdapter;

/// Start all configured and enabled IM platform adapters, bridging them to `socket`.
pub async fn run(
    home: &Path,
    socket: &Path,
    default_cwd: PathBuf,
    shutdown: watch::Receiver<bool>,
) -> Result<()> {
    let mut adapters: AdapterMap = AdapterMap::new();
    if let Some(cfg) = resolve_feishu(home)? {
        let adapter: Arc<dyn crate::adapter::ImAdapter> = Arc::new(FeishuAdapter::new(cfg));
        adapters.insert(PlatformId::Feishu, adapter);
    }
    if let Some(cfg) = resolve_telegram(home)? {
        let adapter: Arc<dyn crate::adapter::ImAdapter> =
            Arc::new(TelegramAdapter::new(cfg, socket.to_path_buf()));
        adapters.insert(PlatformId::Telegram, adapter);
    }

    if adapters.is_empty() {
        return Ok(());
    }

    let router = ImRouter::new(
        home.to_path_buf(),
        socket.to_path_buf(),
        default_cwd,
        adapters,
    );
    router.run(shutdown).await
}

/// Check whether at least one IM platform is enabled in configuration.
pub fn any_enabled(home: &Path) -> bool {
    matches!(resolve_feishu(home), Ok(Some(_))) || matches!(resolve_telegram(home), Ok(Some(_)))
}
