//! Admission HandlerLists in the same native plugin registry as world events.
use super::*;
use crate::server::players::login_events::{LoginContext, LoginEvent, LoginListenerFailure};

impl NativeStructureEventRegistry {
    pub fn register_login_listener(
        &self,
        plugin: NativePluginId,
        kind: LoginEventKind,
        priority: EventPriority,
        callback: Arc<LoginListener>,
    ) -> Result<NativeListenerId, StructureSpawnDispatchError> {
        self.register(plugin, priority, false, Callback::Login(kind, callback))
    }

    pub fn register_login_exception_listener(
        &self,
        plugin: NativePluginId,
        priority: EventPriority,
        callback: Arc<LoginExceptionListener>,
    ) -> Result<NativeListenerId, StructureSpawnDispatchError> {
        self.register(plugin, priority, false, Callback::LoginException(callback))
    }

    fn login_snapshot(
        &self,
        kind: Option<LoginEventKind>,
    ) -> Result<Vec<Arc<Registration>>, StructureSpawnDispatchError> {
        let lists = self
            .listeners
            .read()
            .map_err(|_| StructureSpawnDispatchError::RegistryPoisoned)?;
        let buckets = match kind {
            Some(kind) => &lists.login[kind as usize],
            None => &lists.login_exception,
        };
        Ok(buckets.iter().flatten().cloned().collect())
    }

    /// The legacy PlayerLoginEvent hook uses whether there were any registered
    /// listeners to distinguish a native login from the compatibility path.
    pub(crate) fn dispatch_login(
        &self,
        context: &LoginContext<'_>,
        event: &mut LoginEvent<'_>,
    ) -> Result<bool, StructureSpawnDispatchError> {
        self.check_tick_thread()?;
        if self.loading.load(Ordering::Acquire) {
            return Err(StructureSpawnDispatchError::LifecycleLoading);
        }
        let listeners = self.login_snapshot(Some(event.kind()))?;
        for entry in &listeners {
            if !entry.plugin.enabled.load(Ordering::Acquire) {
                continue;
            }
            let Callback::Login(_, callback) = &entry.callback else {
                unreachable!()
            };
            if let Err(error) = call_listener(|| callback(context, event))
                && let Some(failure) = self.report_login_error(entry, error, event.kind().name())
            {
                for listener in self.login_snapshot(None)? {
                    if !listener.plugin.enabled.load(Ordering::Acquire) {
                        continue;
                    }
                    let Callback::LoginException(callback) = &listener.callback else {
                        unreachable!()
                    };
                    if let Err(error) = call_listener(|| callback(&failure, context, event)) {
                        self.report_login_error(&listener, error, "ServerExceptionEvent");
                    }
                }
            }
        }
        Ok(!listeners.is_empty())
    }

    fn report_login_error(
        &self,
        entry: &Registration,
        error: NativeListenerError,
        event_name: &'static str,
    ) -> Option<LoginListenerFailure> {
        let message = match error {
            NativeListenerError::AuthorNag(message) => {
                if entry.plugin.naggable.swap(false, Ordering::AcqRel) {
                    self.diagnostics
                        .report(StructureEventDiagnostic::AuthorNag {
                            plugin: entry.plugin.metadata.clone(),
                            message,
                        });
                }
                return None;
            }
            NativeListenerError::Failure(message) => message,
        };
        self.diagnostics
            .report(StructureEventDiagnostic::ListenerFailure {
                plugin: entry.plugin.metadata.clone(),
                listener: entry.id,
                event_name,
                message: message.clone(),
            });
        Some(LoginListenerFailure {
            plugin: entry.plugin.metadata.clone(),
            listener: entry.id,
            message,
        })
    }
}
