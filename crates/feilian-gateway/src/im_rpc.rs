//! Gateway RPC handlers for IM session bindings, deduplication, and polling cursors.

use feilian_protocol::{ImBindingInfo, Request, Response};
use feilian_store::StoreError;
use tokio::sync::mpsc;

use crate::{Gateway, Result, write_json};

impl Gateway {
    pub(crate) fn dispatch_im_rpc(
        &self,
        request: Request,
        writer: &mpsc::UnboundedSender<String>,
    ) -> Result<()> {
        match request {
            Request::ImBindingGet {
                platform,
                account_id,
                chat_id,
                thread_id,
            } => {
                let binding = self
                    .store
                    .get_im_binding(&platform, &account_id, &chat_id, &thread_id)?
                    .map(to_binding_info);
                write_json(writer, &Response::ImBinding { binding });
            }
            Request::ImBindingSet {
                platform,
                account_id,
                chat_id,
                thread_id,
                session_id,
            } => match self.store.upsert_im_binding(
                &platform,
                &account_id,
                &chat_id,
                &thread_id,
                &session_id,
            ) {
                Ok(binding) => write_json(
                    writer,
                    &Response::ImBinding {
                        binding: Some(to_binding_info(binding)),
                    },
                ),
                Err(StoreError::SessionNotFound(id)) => write_json(
                    writer,
                    &Response::Error {
                        message: format!("no such session: {id}"),
                    },
                ),
                Err(err) => return Err(err.into()),
            },
            Request::ImEventClaim {
                platform,
                event_id,
                ttl_secs,
            } => {
                let claimed = self.store.claim_im_event(&platform, &event_id, ttl_secs)?;
                write_json(writer, &Response::ImEventClaimed { claimed });
            }
            Request::ImCursorGet {
                platform,
                account_id,
            } => {
                let cursor = self.store.get_im_cursor(&platform, &account_id)?;
                write_json(writer, &Response::ImCursor { cursor });
            }
            Request::ImCursorSet {
                platform,
                account_id,
                cursor,
            } => {
                self.store.set_im_cursor(&platform, &account_id, &cursor)?;
                write_json(
                    writer,
                    &Response::ImCursor {
                        cursor: Some(cursor),
                    },
                );
            }
            _ => {}
        }
        Ok(())
    }
}

fn to_binding_info(binding: feilian_store::ImBinding) -> ImBindingInfo {
    ImBindingInfo {
        platform: binding.platform,
        account_id: binding.account_id,
        chat_id: binding.chat_id,
        thread_id: binding.thread_id,
        session_id: binding.session_id,
        updated_at: binding.updated_at,
    }
}
