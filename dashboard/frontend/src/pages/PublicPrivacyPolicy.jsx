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

        <article className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
          <header className="wlm-band-sage px-6 py-7 sm:px-8 sm:py-8 space-y-4">
            <div className="flex flex-wrap items-start justify-between gap-4">
              <div className="space-y-2 max-w-2xl">
                <p className="font-mono text-[11px] font-semibold uppercase tracking-[0.16em] text-band-sage-accent flex items-center gap-1.5">
                  <ShieldCheckIcon className="h-4 w-4" aria-hidden="true" />
                  WLMN / PRIVACY POLICY
                </p>
                <h1 className="font-atlas text-3xl sm:text-4xl font-extrabold tracking-tight text-band-sage-ink">
                  Privacy Policy
                </h1>
                {policy && (
                  <p className="font-mono text-xs text-band-sage-muted">
                    {policy.organization} · Version {policy.version} · Effective {policy.effective_date}
                  </p>
                )}
              </div>
            </div>
            {policy?.summary && (
              <p className="text-sm sm:text-base text-band-sage-ink/90 leading-relaxed max-w-2xl pt-2 border-t border-band-sage-line">
                {policy.summary}
              </p>
            )}
          </header>

          <div className="bg-card p-6 sm:p-8 space-y-6">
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
                <div className="divide-y divide-line">
                  {(policy.sections || []).map((section, idx) => (
                    <section key={section.heading} className="py-5 first:pt-0 last:pb-0 space-y-2">
                      <div className="flex items-center gap-2.5">
                        <span className="font-mono text-[11px] font-bold text-accent-ink tabular-nums">
                          {String(idx + 1).padStart(2, '0')}
                        </span>
                        <h2 className="font-atlas text-lg font-bold text-ink flex items-center gap-2">
                          <DocumentTextIcon className="h-4 w-4 text-accent-ink shrink-0" aria-hidden="true" />
                          {section.heading}
                        </h2>
                      </div>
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

                <div className="pt-5 border-t border-line flex flex-wrap gap-3">
                  <Link
                    to="/privacy"
                    className="wlm-pressable inline-flex items-center justify-center rounded-xl bg-accent hover:bg-accent-hover px-4 py-2.5 text-sm font-semibold text-on-accent transition-colors"
                  >
                    Open My Privacy Settings
                  </Link>
                  <Link
                    to="/privacy/request"
                    className="wlm-pressable inline-flex items-center justify-center rounded-xl bg-canvas hover:bg-hover border border-line px-4 py-2.5 text-sm font-semibold text-ink transition-colors"
                  >
                    Submit a Request Without Signing In
                  </Link>
                </div>
              </>
            )}
          </div>
        </article>
      </div>
    </div>
  );
}
