use super::{
    NavigationCancelOutcome, NavigationCompletion, NavigationError, NavigationErrorKind,
    NavigationExchangeId, NavigationProgress, NavigationRequest, NavigationTransportRequest,
    PendingNavigation, View, ViewEvent, is_same_origin_http,
};
use rarog_fetch::{
    CredentialsMode, FetchLimits, FetchRequest, FetchResponse, RedirectMode, RequestDestination,
    RequestMode,
};
use rarog_url::{Origin, WebUrl};

const MAX_NAVIGATION_REDIRECTS: usize = 20;

impl View {
    pub(super) fn active_exchange(&self) -> Option<NavigationExchangeId> {
        self.pending_navigation
            .as_ref()
            .map(PendingNavigation::exchange_id)
    }

    /// Cancel only the exchange owning a transport failure.
    pub fn cancel_navigation_exchange(
        &mut self,
        exchange: NavigationExchangeId,
    ) -> NavigationCancelOutcome {
        if self.active_exchange() != Some(exchange) {
            return NavigationCancelOutcome::Stale;
        }
        self.cancel_navigation(exchange.navigation)
    }

    /// Complete one identified transport exchange. A follow-up must go through the Host.
    pub fn complete_navigation_exchange(
        &mut self,
        exchange: NavigationExchangeId,
        response: FetchResponse,
    ) -> NavigationProgress {
        self.complete_navigation_exchange_with_runtime(exchange, response, None)
    }

    /// Retire the old document's callbacks only after accepting the final response.
    pub fn complete_navigation_exchange_with_runtime(
        &mut self,
        exchange: NavigationExchangeId,
        response: FetchResponse,
        runtime: Option<&mut dyn rarog_script::DocumentScriptRuntime>,
    ) -> NavigationProgress {
        let Some(pending) = self
            .pending_navigation
            .as_ref()
            .filter(|pending| pending.exchange_id() == exchange)
        else {
            return NavigationProgress::Complete(NavigationCompletion::Stale);
        };
        if !matches!(response.status(), 301 | 302 | 303 | 307 | 308) {
            return NavigationProgress::Complete(self.finish_navigation(
                exchange.navigation,
                response,
                runtime,
            ));
        }
        let redirect = self.prepare_redirect(pending, &response);
        let Some(pending) = &mut self.pending_navigation else {
            return NavigationProgress::Complete(NavigationCompletion::Stale);
        };
        match redirect {
            Ok((target, fetch)) => {
                pending.visited.push(pending.fetch_request.url().clone());
                pending.requested_url = target;
                pending.fetch_request = fetch;
                NavigationProgress::Follow(NavigationTransportRequest {
                    exchange: pending.exchange_id(),
                    request: pending.fetch_request.network_request(),
                })
            }
            Err(error) => {
                let url = pending.requested_url.clone();
                self.pending_navigation = None;
                NavigationProgress::Complete(self.navigation_failed(
                    exchange.navigation,
                    url,
                    error,
                ))
            }
        }
    }

    fn prepare_redirect(
        &self,
        pending: &PendingNavigation,
        response: &FetchResponse,
    ) -> Result<(WebUrl, FetchRequest), NavigationError> {
        use NavigationErrorKind as Kind;
        validate_navigation_response_url(pending, response)?;
        if pending.visited.len() >= MAX_NAVIGATION_REDIRECTS {
            return Err(NavigationError::new(
                Kind::RedirectLimitExceeded,
                "document redirect hop limit exceeded",
            ));
        }
        let mut locations = response.headers().values("location");
        let location = locations
            .next()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let Some(location) = location.filter(|_| locations.next().is_none()) else {
            return Err(NavigationError::new(
                Kind::InvalidRedirectLocation,
                "expected one nonempty Location header",
            ));
        };
        let current = &pending.requested_url;
        let mut target = current.join(location).map_err(|error| {
            NavigationError::new(Kind::InvalidRedirectLocation, error.to_string())
        })?;
        if target.fragment().is_none() {
            target = target.with_fragment(current.fragment());
        }
        let origin = current.origin().map_err(|error| {
            NavigationError::new(Kind::InvalidRedirectLocation, error.to_string())
        })?;
        if !is_same_origin_http(&target, &origin) {
            return Err(NavigationError::new(
                Kind::RedirectBlocked,
                "document redirect must stay within the same HTTP(S) origin and omit URL credentials",
            ));
        }
        let transport_url = target.without_fragment();
        if pending.fetch_request.url() == &transport_url || pending.visited.contains(&transport_url)
        {
            return Err(NavigationError::new(
                Kind::RedirectLoop,
                "document redirect revisits a transport URL",
            ));
        }
        let request =
            NavigationRequest::new(target.as_str()).with_user_initiated(pending.user_initiated);
        if !self.shared.host_policy.allow_navigation(self.id, &request) {
            self.shared
                .event_sink
                .on_event(&ViewEvent::NavigationBlocked {
                    view: self.id,
                    request,
                });
            return Err(NavigationError::new(
                Kind::RedirectBlocked,
                "Host policy rejected the redirect target",
            ));
        }
        let fetch = document_fetch_request(
            target.clone(),
            pending.fetch_request.origin().clone(),
            pending.fetch_request.limits(),
        )?;
        Ok((target, fetch))
    }
}

pub(super) fn validate_navigation_response_url(
    pending: &PendingNavigation,
    response: &FetchResponse,
) -> Result<(), NavigationError> {
    use NavigationErrorKind as Kind;
    let response_url = response.url().ok_or_else(|| {
        NavigationError::new(
            Kind::MissingResponseUrl,
            "document response must identify the transport response URL",
        )
    })?;
    if response_url != pending.fetch_request.url() {
        return Err(NavigationError::new(
            Kind::UnexpectedResponseUrl,
            "network backend changed the response URL outside Rarog redirect policy",
        ));
    }
    Ok(())
}

pub(super) fn document_fetch_request(
    target: WebUrl,
    origin: Origin,
    limits: FetchLimits,
) -> Result<FetchRequest, NavigationError> {
    let mut request = FetchRequest::try_new(target, origin, limits).map_err(|error| {
        NavigationError::new(NavigationErrorKind::FetchPolicy, error.to_string())
    })?;
    request.set_mode(RequestMode::Navigate);
    request.set_credentials(CredentialsMode::Include);
    request.set_redirect(RedirectMode::Manual);
    request.set_destination(RequestDestination::Document);
    Ok(request)
}
