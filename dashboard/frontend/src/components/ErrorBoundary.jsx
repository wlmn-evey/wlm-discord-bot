import React from 'react';
import {
  ArrowPathIcon,
  ExclamationTriangleIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import ModalPortal from './ModalPortal';
import { isTopModal, popModal, pushModal } from './modalStack';

let nextDrawerModalSeq = 0;

const FOCUSABLE_SELECTOR =
  'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), summary, [tabindex]:not([tabindex="-1"])';

const DEFAULT_DESCRIPTIONS = {
  page: 'An unexpected error interrupted this page. Try again or reload to get back to work.',
  section:
    'An unexpected error interrupted this view. Your navigation and other tools are unaffected. Try again or open another section.',
  drawer:
    'An unexpected error interrupted this panel. The rest of your dashboard is unaffected.',
};

/**
 * Synthesis ErrorBoundary for root, route outlets, and slide-over drawers.
 * Intentionally avoids React Router or context hooks so it can safely render
 * even if providers higher in the tree throw.
 */
class ErrorBoundary extends React.Component {
  constructor(props) {
    super(props);
    this.state = { hasError: false, error: null, prevResetKey: props.resetKey };
    this.modalId = `error-boundary-drawer-${++nextDrawerModalSeq}`;
    this.drawerPanelRef = React.createRef();
    this.previouslyFocused = null;
    this.drawerModalActive = false;
    this.handleRetry = this.handleRetry.bind(this);
    this.handleDismiss = this.handleDismiss.bind(this);
    this.handleReload = this.handleReload.bind(this);
    this.handleKeyDown = this.handleKeyDown.bind(this);
  }

  static getDerivedStateFromError(error) {
    return { hasError: true, error };
  }

  static getDerivedStateFromProps(props, state) {
    if (props.resetKey !== state.prevResetKey) {
      return {
        hasError: false,
        error: null,
        prevResetKey: props.resetKey,
      };
    }
    return null;
  }

  componentDidCatch(error, errorInfo) {
    console.error('[ErrorBoundary] Uncaught render error:', error, errorInfo);
  }

  activateDrawerModal() {
    if (this.drawerModalActive) return;
    this.drawerModalActive = true;
    this.previouslyFocused =
      typeof document !== 'undefined' && document.activeElement instanceof HTMLElement
        ? document.activeElement
        : null;
    pushModal(this.modalId);
    window.addEventListener('keydown', this.handleKeyDown, true);
    const panel = this.drawerPanelRef.current;
    if (panel) {
      const firstFocusable = panel.querySelector(FOCUSABLE_SELECTOR);
      if (firstFocusable instanceof HTMLElement) {
        firstFocusable.focus();
      } else {
        panel.focus();
      }
    }
  }

  deactivateDrawerModal() {
    if (!this.drawerModalActive) return;
    this.drawerModalActive = false;
    window.removeEventListener('keydown', this.handleKeyDown, true);
    popModal(this.modalId);
    const prev = this.previouslyFocused;
    this.previouslyFocused = null;
    if (prev && prev.isConnected) {
      prev.focus();
    }
  }

  componentDidMount() {
    if (this.props.variant === 'drawer' && this.state.hasError) {
      this.activateDrawerModal();
    }
  }

  componentDidUpdate(_prevProps, prevState) {
    if (this.props.variant !== 'drawer') return;
    if (!prevState.hasError && this.state.hasError) {
      this.activateDrawerModal();
    } else if (prevState.hasError && !this.state.hasError) {
      this.deactivateDrawerModal();
    }
  }

  componentWillUnmount() {
    this.deactivateDrawerModal();
  }

  handleKeyDown(e) {
    if (!isTopModal(this.modalId)) return;
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopImmediatePropagation();
      this.handleDismiss();
      return;
    }
    if (e.key === 'Tab') {
      const panel = this.drawerPanelRef.current;
      if (!panel) return;
      const focusables = Array.from(panel.querySelectorAll(FOCUSABLE_SELECTOR)).filter(
        (el) => el instanceof HTMLElement
      );
      if (focusables.length === 0) {
        e.preventDefault();
        panel.focus();
        return;
      }
      const first = focusables[0];
      const last = focusables[focusables.length - 1];
      const active = document.activeElement;
      if (!panel.contains(active)) {
        e.preventDefault();
        (e.shiftKey ? last : first).focus();
      } else if (e.shiftKey && active === first) {
        e.preventDefault();
        last.focus();
      } else if (!e.shiftKey && active === last) {
        e.preventDefault();
        first.focus();
      }
    }
  }

  handleRetry() {
    this.setState({ hasError: false, error: null });
  }

  handleDismiss() {
    this.setState({ hasError: false, error: null });
    this.props.onReset?.();
  }

  handleReload() {
    window.location.reload();
  }

  render() {
    if (!this.state.hasError) {
      return this.props.children;
    }

    const { variant = 'section', title, description, onReset } = this.props;
    const heading = title || 'Something went unexpectedly wrong';
    const message =
      description || DEFAULT_DESCRIPTIONS[variant] || DEFAULT_DESCRIPTIONS.section;
    const errorDetail = this.state.error?.message || String(this.state.error || '');

    const cardBody = (
      <div className="space-y-5">
        <div className="flex items-start justify-between gap-3">
          <div className="flex items-start gap-3.5 min-w-0">
            <div className="p-2.5 rounded-xl bg-clay-bg border border-clay-border text-clay-ink shrink-0">
              <ExclamationTriangleIcon className="h-6 w-6" aria-hidden="true" />
            </div>
            <div className="min-w-0">
              <h2 className="font-display text-lg sm:text-xl font-bold text-ink tracking-tight">
                {heading}
              </h2>
              <p className="text-sm text-ink-secondary mt-1.5 leading-relaxed">{message}</p>
            </div>
          </div>
          {variant === 'drawer' && onReset && (
            <button
              type="button"
              onClick={this.handleDismiss}
              aria-label="Close panel"
              className="wlm-pressable text-ink-muted hover:text-ink p-1.5 rounded-lg hover:bg-hover shrink-0"
            >
              <XMarkIcon className="h-5 w-5" aria-hidden="true" />
            </button>
          )}
        </div>

        {errorDetail && (
          <details className="wlm-inset px-3.5 py-2.5 text-xs text-ink-muted">
            <summary className="cursor-pointer font-medium text-ink-secondary select-none">
              Technical details
            </summary>
            <p className="mt-2 font-mono text-[11px] text-clay-ink break-words whitespace-pre-wrap">
              {errorDetail}
            </p>
          </details>
        )}

        <div className="flex flex-wrap items-center gap-2.5 pt-1">
          <button
            type="button"
            onClick={this.handleRetry}
            className="wlm-pressable inline-flex items-center gap-1.5 rounded-xl bg-accent hover:bg-accent-hover text-on-accent text-sm font-semibold px-4 py-2.5 shadow-2xs"
          >
            <ArrowPathIcon className="h-4 w-4" aria-hidden="true" />
            Try Again
          </button>
          {variant === 'drawer' && onReset ? (
            <button
              type="button"
              onClick={this.handleDismiss}
              className="wlm-pressable inline-flex items-center gap-1.5 rounded-xl border border-line bg-inset hover:bg-hover text-ink text-sm font-medium px-4 py-2.5"
            >
              Close Dossier
            </button>
          ) : (
            <button
              type="button"
              onClick={this.handleReload}
              className="wlm-pressable inline-flex items-center gap-1.5 rounded-xl border border-line bg-inset hover:bg-hover text-ink text-sm font-medium px-4 py-2.5"
            >
              Reload Page
            </button>
          )}
        </div>
      </div>
    );

    if (variant === 'drawer') {
      return (
        <ModalPortal>
          <div
            className="fixed inset-0 z-50 flex justify-end"
            role="dialog"
            aria-modal="true"
            aria-label={heading}
          >
            <div
              className="fixed inset-0 backdrop-blur-[2px]"
              style={{ backgroundColor: 'var(--scrim)' }}
              onClick={this.handleDismiss}
              aria-hidden="true"
            />
            <div
              ref={this.drawerPanelRef}
              tabIndex={-1}
              role="alert"
              className="relative z-10 w-full max-w-md bg-card border-l border-line shadow-2xl h-full flex flex-col justify-center p-6 sm:p-8 focus:outline-none"
            >
              {cardBody}
            </div>
          </div>
        </ModalPortal>
      );
    }

    if (variant === 'page') {
      return (
        <div className="min-h-screen bg-canvas text-ink flex items-center justify-center p-4 sm:p-6">
          <div
            role="alert"
            className="wlm-ledger rounded-xl p-7 sm:p-8 max-w-lg w-full"
          >
            {cardBody}
          </div>
        </div>
      );
    }

    return (
      <div className="p-6 sm:p-10 flex items-center justify-center min-h-[50vh]">
        <div
          role="alert"
          className="wlm-ledger rounded-xl p-6 sm:p-7 max-w-lg w-full"
        >
          {cardBody}
        </div>
      </div>
    );
  }
}

export default ErrorBoundary;
