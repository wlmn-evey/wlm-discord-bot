import React, { useEffect, useState } from 'react';
import { Link } from 'react-router-dom';
import { ShieldCheckIcon, DocumentTextIcon, LockClosedIcon } from '@heroicons/react/24/outline';
import MemberPortalHeader from '../components/MemberPortalHeader';
import { apiFetch } from '../api';

export default function PublicPrivacyPolicy() {
  const [policy, setPolicy] = useState(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState(null);

  useEffect(() => {
    document.title = 'Privacy Policy · WLM Community';
    const controller = new AbortController();
    apiFetch('/api/public/privacy/policy', {
      suppressUnauthorized: true,
      signal: controller.signal,
    })
      .then((data) => {
        if (!controller.signal.aborted) setPolicy(data);
      })
      .catch((err) => {
        if (err?.name === 'AbortError' || controller.signal.aborted) return;
        setError(err.message || 'Could not load the privacy policy right now.');
      })
      .finally(() => {
        if (!controller.signal.aborted) setLoading(false);
      });
    return () => {
      controller.abort();
    };
  }, []);

  return (
    <div className="min-h-screen wlm-atelier-bg text-ink py-8 sm:py-10 px-4 sm:px-6">
      <div className="max-w-3xl mx-auto space-y-6 wlm-page-enter">
        <MemberPortalHeader activePortal="policy" />

        <div className="wlm-surface p-6 sm:p-8 space-y-6">
          <div className="flex items-start gap-4">
            <div className="p-3 rounded-xl bg-accent-soft border border-accent-border text-accent-ink shrink-0">
              <ShieldCheckIcon className="h-7 w-7" aria-hidden="true" />
            </div>
            <div>
              <h1 className="font-display text-2xl sm:text-3xl font-bold text-ink">
                Privacy Policy
              </h1>
              {policy && (
                <p className="text-sm text-ink-muted mt-1">
                  {policy.organization} · Version {policy.version} · Effective {policy.effective_date}
                </p>
              )}
            </div>
          </div>

          {loading && (
            <div className="py-12 text-center text-ink-muted text-sm">Loading privacy policy...</div>
          )}

          {error && (
            <div
              role="alert"
              className="p-4 rounded-xl bg-clay-bg border border-clay-border text-clay-ink text-sm"
            >
              {error}
            </div>
          )}

          {policy && (
            <>
              <p className="text-base text-ink-secondary leading-relaxed wlm-inset p-4">
                {policy.summary}
              </p>

              <div className="space-y-5">
                {(policy.sections || []).map((section) => (
                  <section
                    key={section.heading}
                    className="border-t border-line pt-5 first:border-t-0 first:pt-0"
                  >
                    <h2 className="font-display text-lg font-semibold text-ink mb-2 flex items-center gap-2">
                      <DocumentTextIcon className="h-5 w-5 text-accent-ink shrink-0" aria-hidden="true" />
                      {section.heading}
                    </h2>
                    <p className="text-sm sm:text-base text-ink-secondary leading-relaxed">
                      {section.body}
                    </p>
                  </section>
                ))}
              </div>

              {policy.opt_out_persistence_notice && (
                <div className="rounded-xl bg-accent-soft border border-accent-border p-4 text-sm text-accent-ink flex gap-3">
                  <LockClosedIcon className="h-5 w-5 text-accent-ink shrink-0 mt-0.5" aria-hidden="true" />
                  <p>{policy.opt_out_persistence_notice}</p>
                </div>
              )}

              <div className="pt-4 border-t border-line flex flex-wrap gap-3">
                <Link
                  to="/privacy"
                  className="wlm-pressable inline-flex items-center justify-center rounded-xl bg-accent hover:bg-accent-hover px-4 py-2.5 text-sm font-semibold text-on-accent transition-colors"
                >
                  Open My Privacy Settings
                </Link>
                <Link
                  to="/privacy/request"
                  className="wlm-pressable inline-flex items-center justify-center rounded-xl bg-inset hover:bg-hover border border-line px-4 py-2.5 text-sm font-semibold text-ink transition-colors"
                >
                  Submit a Request Without Signing In
                </Link>
              </div>
            </>
          )}
        </div>
      </div>
    </div>
  );
}
