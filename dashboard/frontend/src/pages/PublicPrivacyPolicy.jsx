import React, { useEffect, useState } from 'react';
import { Link } from 'react-router-dom';
import { ShieldCheckIcon, ArrowLeftIcon, DocumentTextIcon, LockClosedIcon } from '@heroicons/react/24/outline';
import { BrandBadge } from '../components/BrandLogo';
import { apiFetch } from '../api';

export default function PublicPrivacyPolicy() {
  const [policy, setPolicy] = useState(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState(null);

  useEffect(() => {
    document.title = 'Privacy Policy · WLM Community';
    let cancelled = false;
    apiFetch('/api/public/privacy/policy', { suppressUnauthorized: true })
      .then((data) => {
        if (!cancelled) setPolicy(data);
      })
      .catch((err) => {
        if (!cancelled) setError(err.message || 'Could not load the privacy policy right now.');
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  return (
    <div className="min-h-screen bg-gray-900 text-gray-100 py-10 px-4 sm:px-6">
      <div className="max-w-3xl mx-auto space-y-6">
        <div className="flex flex-wrap items-center justify-between gap-3 pb-1 border-b border-gray-800">
          <Link to="/" className="inline-flex items-center gap-2.5 text-white hover:text-indigo-200 transition">
            <BrandBadge size="sm" />
            <span className="text-sm font-semibold tracking-tight">Wanna Learn More Network</span>
          </Link>
          <Link to="/" className="text-sm text-gray-400 hover:text-gray-200">
            Staff Dashboard
          </Link>
        </div>
        <div className="flex flex-wrap items-center justify-between gap-3">
          <Link
            to="/privacy"
            className="inline-flex items-center gap-2 text-sm text-indigo-300 hover:text-indigo-200 transition"
          >
            <ArrowLeftIcon className="h-4 w-4" />
            Manage Your Privacy Settings
          </Link>
          <div className="flex items-center gap-4 text-sm">
            <Link to="/privacy/request" className="text-indigo-300 hover:text-indigo-200">
              Submit a Data Request
            </Link>
          </div>
        </div>

        <div className="bg-gray-800 border border-gray-700 rounded-2xl p-6 sm:p-8 shadow-xl space-y-6">
          <div className="flex items-start gap-4">
            <div className="p-3 rounded-xl bg-indigo-500/15 border border-indigo-500/30 text-indigo-300 shrink-0">
              <ShieldCheckIcon className="h-7 w-7" />
            </div>
            <div>
              <h1 className="text-2xl sm:text-3xl font-bold text-white">Privacy Policy</h1>
              {policy && (
                <p className="text-sm text-gray-400 mt-1">
                  {policy.organization} · Version {policy.version} · Effective {policy.effective_date}
                </p>
              )}
            </div>
          </div>

          {loading && (
            <div className="py-12 text-center text-gray-400 text-sm">Loading privacy policy...</div>
          )}

          {error && (
            <div className="p-4 rounded-xl bg-red-900/40 border border-red-600/60 text-red-200 text-sm">
              {error}
            </div>
          )}

          {policy && (
            <>
              <p className="text-base text-gray-200 leading-relaxed bg-gray-900/60 border border-gray-700/80 rounded-xl p-4">
                {policy.summary}
              </p>

              <div className="space-y-5">
                {(policy.sections || []).map((section) => (
                  <section
                    key={section.heading}
                    className="border-t border-gray-700/70 pt-5 first:border-t-0 first:pt-0"
                  >
                    <h2 className="text-lg font-semibold text-white mb-2 flex items-center gap-2">
                      <DocumentTextIcon className="h-5 w-5 text-indigo-400 shrink-0" />
                      {section.heading}
                    </h2>
                    <p className="text-sm sm:text-base text-gray-300 leading-relaxed">{section.body}</p>
                  </section>
                ))}
              </div>

              {policy.opt_out_persistence_notice && (
                <div className="rounded-xl bg-indigo-950/50 border border-indigo-500/40 p-4 text-sm text-indigo-100 flex gap-3">
                  <LockClosedIcon className="h-5 w-5 text-indigo-300 shrink-0 mt-0.5" />
                  <p>{policy.opt_out_persistence_notice}</p>
                </div>
              )}

              <div className="pt-4 border-t border-gray-700/70 flex flex-wrap gap-3">
                <Link
                  to="/privacy"
                  className="inline-flex items-center justify-center rounded-lg bg-indigo-600 hover:bg-indigo-500 px-4 py-2.5 text-sm font-semibold text-white transition"
                >
                  Open My Privacy Settings
                </Link>
                <Link
                  to="/privacy/request"
                  className="inline-flex items-center justify-center rounded-lg bg-gray-700 hover:bg-gray-600 px-4 py-2.5 text-sm font-semibold text-gray-100 transition"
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
