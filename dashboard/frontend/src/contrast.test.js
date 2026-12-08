import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

const SRC_DIR = path.dirname(fileURLToPath(import.meta.url));
const FRONTEND_DIR = path.resolve(SRC_DIR, '..');

/**
 * Convert CSS Color 4 OKLCH(L, C, hDeg) to linear sRGB and WCAG 2.1 relative luminance.
 */
function oklchToRelativeLuminance(L, C, hDeg) {
  const h = (hDeg * Math.PI) / 180;
  const a = C * Math.cos(h);
  const b = C * Math.sin(h);

  const l_ = L + 0.3963377774 * a + 0.2158037573 * b;
  const m_ = L - 0.1055613458 * a - 0.0638541728 * b;
  const s_ = L - 0.0894841775 * a - 1.2914855480 * b;

  const l = l_ * l_ * l_;
  const m = m_ * m_ * m_;
  const s = s_ * s_ * s_;

  const clamp = (v) => Math.min(1, Math.max(0, v));
  const r = clamp(+4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s);
  const g = clamp(-1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s);
  const bl = clamp(-0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s);

  return 0.2126 * r + 0.7152 * g + 0.0722 * bl;
}

function contrastRatio(lumA, lumB) {
  const hi = Math.max(lumA, lumB);
  const lo = Math.min(lumA, lumB);
  return (hi + 0.05) / (lo + 0.05);
}

function parseOklchToken(block, tokenName) {
  const escaped = tokenName.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const match = block.match(
    new RegExp(`${escaped}\\s*:\\s*oklch\\(\\s*([0-9.]+)\\s+([0-9.]+)\\s+([0-9.]+)\\s*\\)`)
  );
  if (!match) {
    throw new Error(`Could not find OKLCH token ${tokenName}`);
  }
  return {
    L: Number.parseFloat(match[1]),
    C: Number.parseFloat(match[2]),
    h: Number.parseFloat(match[3]),
  };
}

function extractThemeBlocks(css) {
  const lightMatch = css.match(/:root,\s*\[data-theme="light"\]\s*\{([\s\S]*?)\n\}/);
  const darkMatch = css.match(/\[data-theme="dark"\]\s*\{([\s\S]*?)\n\}/);
  if (!lightMatch) throw new Error('Light theme block not found in index.css');
  if (!darkMatch) throw new Error('Dark theme block not found in index.css');
  return { lightBlock: lightMatch[1], darkBlock: darkMatch[1] };
}

describe('WLMN Synthesis OKLCH CTA contrast & design tokens (DESIGN-03/06/07/13/14)', () => {
  const css = fs.readFileSync(path.join(SRC_DIR, 'index.css'), 'utf8');
  const { lightBlock, darkBlock } = extractThemeBlocks(css);

  const ctaFillTokens = [
    '--accent',
    '--accent-hover',
    '--warning-fill',
    '--warning-fill-hover',
    '--success-fill',
    '--success-fill-hover',
    '--danger-fill',
    '--danger-fill-hover',
  ];

  it('meets WCAG 2.1 AA (>= 4.5:1) for all primary, warning, success, and danger fills in Light Mode', () => {
    const ink = parseOklchToken(lightBlock, '--ink-on-accent');
    const inkLum = oklchToRelativeLuminance(ink.L, ink.C, ink.h);

    for (const token of ctaFillTokens) {
      const fill = parseOklchToken(lightBlock, token);
      const fillLum = oklchToRelativeLuminance(fill.L, fill.C, fill.h);
      const ratio = contrastRatio(fillLum, inkLum);
      expect(ratio, `Light mode ${token} vs --ink-on-accent (${ratio.toFixed(2)}:1)`).toBeGreaterThanOrEqual(4.5);
    }
  });

  it('meets WCAG 2.1 AAA (>= 7.0:1, Decision 3A) for all CTA fills in Twilight Dark Mode', () => {
    const ink = parseOklchToken(darkBlock, '--ink-on-accent');
    expect(ink.L).toBeLessThanOrEqual(0.2);
    const inkLum = oklchToRelativeLuminance(ink.L, ink.C, ink.h);

    for (const token of ctaFillTokens) {
      const fill = parseOklchToken(darkBlock, token);
      const fillLum = oklchToRelativeLuminance(fill.L, fill.C, fill.h);
      const ratio = contrastRatio(fillLum, inkLum);
      expect(ratio, `Dark mode ${token} vs --ink-on-accent (${ratio.toFixed(2)}:1)`).toBeGreaterThanOrEqual(7.0);
    }

    // Primary and warning fills achieve > 9.5:1 per Locked Decision 3A
    for (const heroToken of ['--accent', '--warning-fill', '--success-fill']) {
      const fill = parseOklchToken(darkBlock, heroToken);
      const ratio = contrastRatio(oklchToRelativeLuminance(fill.L, fill.C, fill.h), inkLum);
      expect(ratio, `Dark mode ${heroToken} AAA target (${ratio.toFixed(2)}:1)`).toBeGreaterThan(9.5);
    }
  });

  it('wires all four spacing density CSS custom properties and disables spin/hover transforms under Calm & reduced motion', () => {
    for (const token of [
      '--wlm-section-gap',
      '--wlm-card-pad',
      '--wlm-control-py',
      '--wlm-row-py',
    ]) {
      const usageRegex = new RegExp(`var\\(${token}\\)`);
      expect(css, `${token} must be referenced by CSS layout rules`).toMatch(usageRegex);
    }

    expect(css).toContain('[data-motion="calm"] .animate-spin');
    expect(css).toContain(':root:not([data-motion="full"]) .animate-spin');
    expect(css).not.toContain('--color-indigo-600');
    expect(css).not.toContain('.wlm-card-interactive');
    expect(css).not.toContain('.wlm-spotlight');
  });

  it('syncs index.html meta[name="theme-color"] hex values with PreferencesProvider', () => {
    const html = fs.readFileSync(path.join(FRONTEND_DIR, 'index.html'), 'utf8');
    const prefs = fs.readFileSync(path.join(SRC_DIR, 'context', 'PreferencesProvider.jsx'), 'utf8');

    expect(html).toContain('<meta name="theme-color" content="#fafaf7" />');
    expect(html).toContain("resolvedTheme === 'light' ? '#fafaf7' : '#12181b'");
    expect(prefs).toContain("resolvedTheme === 'light' ? '#fafaf7' : '#12181b'");
  });
});
