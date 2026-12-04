import React, { useEffect, useRef } from 'react';
import { usePreferences } from '../context/PreferencesContext';

/**
 * Lightweight 60fps ambient molecular-node light field inspired by the W-L-M-N connected-nodes logo.
 * Gently breathes and responds subtly to cursor proximity; renders a still constellation in Calm Motion
 * and pauses automatically when off-screen or hidden.
 */
export default function MolecularField({
  density = 22,
  className = '',
  interactive = true,
}) {
  const canvasRef = useRef(null);
  const pointerRef = useRef({ x: -9999, y: -9999, active: false });
  const { resolvedTheme, isCalmMotion } = usePreferences();

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return undefined;
    const ctx = canvas.getContext('2d');
    if (!ctx) return undefined;

    let rafId = null;
    let width = 0;
    let height = 0;
    let visible = true;

    // Deterministic pseudo-random seed so the constellation looks balanced on every load
    let seed = 4219;
    const rand = () => {
      seed = (seed * 1664525 + 1013904223) % 4294967296;
      return seed / 4294967296;
    };

    const count = Math.max(8, Math.min(36, density));
    const nodes = Array.from({ length: count }, (_, idx) => {
      const isWarm = idx % 4 === 0;
      const isHeroNode = idx % 7 === 0;
      return {
        nx: 0.06 + rand() * 0.88,
        ny: 0.1 + rand() * 0.8,
        vx: (rand() - 0.5) * 0.16,
        vy: (rand() - 0.5) * 0.12,
        r: isHeroNode ? 5.2 + rand() * 2.5 : 2.1 + rand() * 2.4,
        phase: rand() * Math.PI * 2,
        speed: 0.00045 + rand() * 0.00055,
        warm: isWarm,
        x: 0,
        y: 0,
      };
    });

    const syncPositions = () => {
      for (const n of nodes) {
        n.x = n.nx * width;
        n.y = n.ny * height;
      }
    };

    const palette =
      resolvedTheme === 'dark'
        ? {
            tealNode: [110, 208, 218],
            warmNode: [238, 198, 118],
            lineTeal: [104, 196, 208],
            lineWarm: [232, 190, 112],
            nodeAlpha: 0.34,
            lineAlpha: 0.14,
            haloAlpha: 0.14,
          }
        : {
            tealNode: [15, 118, 129],
            warmNode: [204, 134, 34],
            lineTeal: [15, 118, 129],
            lineWarm: [194, 130, 38],
            nodeAlpha: 0.24,
            lineAlpha: 0.12,
            haloAlpha: 0.13,
          };

    const drawFrame = (ts) => {
      ctx.clearRect(0, 0, width, height);
      const maxDist = Math.min(185, Math.max(115, width * 0.18));
      const ptr = pointerRef.current;

      if (!isCalmMotion) {
        for (const n of nodes) {
          n.x += n.vx + Math.sin(ts * n.speed + n.phase) * 0.14;
          n.y += n.vy + Math.cos(ts * n.speed * 0.9 + n.phase) * 0.11;

          // Gentle elastic repulsion near container borders
          const pad = 16;
          if (n.x < pad) n.vx = Math.abs(n.vx) + 0.02;
          if (n.x > width - pad) n.vx = -Math.abs(n.vx) - 0.02;
          if (n.y < pad) n.vy = Math.abs(n.vy) + 0.02;
          if (n.y > height - pad) n.vy = -Math.abs(n.vy) - 0.02;

          // Subtle organic attraction toward pointer when nearby
          if (interactive && ptr.active) {
            const dx = ptr.x - n.x;
            const dy = ptr.y - n.y;
            const d = Math.hypot(dx, dy);
            if (d > 24 && d < 170) {
              const pull = (1 - d / 170) * 0.035;
              n.x += (dx / d) * pull * 8;
              n.y += (dy / d) * pull * 8;
            }
          }

          // Keep velocity calm and bounded
          n.vx = Math.max(-0.26, Math.min(0.26, n.vx * 0.999));
          n.vy = Math.max(-0.22, Math.min(0.22, n.vy * 0.999));
        }
      }

      // Draw soft connecting molecular bonds
      ctx.lineWidth = 1;
      for (let i = 0; i < nodes.length; i++) {
        const a = nodes[i];
        for (let j = i + 1; j < nodes.length; j++) {
          const b = nodes[j];
          const dist = Math.hypot(a.x - b.x, a.y - b.y);
          if (dist < maxDist) {
            const strength = 1 - dist / maxDist;
            const rgb = a.warm || b.warm ? palette.lineWarm : palette.lineTeal;
            ctx.strokeStyle = `rgba(${rgb[0]}, ${rgb[1]}, ${rgb[2]}, ${(
              strength * palette.lineAlpha
            ).toFixed(3)})`;
            ctx.beginPath();
            ctx.moveTo(a.x, a.y);
            ctx.lineTo(b.x, b.y);
            ctx.stroke();
          }
        }
      }

      // Draw luminous pointer tether filaments when interactive
      if (!isCalmMotion && interactive && ptr.active) {
        for (const n of nodes) {
          const dist = Math.hypot(ptr.x - n.x, ptr.y - n.y);
          if (dist < 155) {
            const strength = 1 - dist / 155;
            const rgb = palette.lineTeal;
            ctx.strokeStyle = `rgba(${rgb[0]}, ${rgb[1]}, ${rgb[2]}, ${(
              strength *
              (palette.lineAlpha * 1.45)
            ).toFixed(3)})`;
            ctx.beginPath();
            ctx.moveTo(ptr.x, ptr.y);
            ctx.lineTo(n.x, n.y);
            ctx.stroke();
          }
        }
      }

      // Draw nodes with gentle outer sunlight halo
      for (const n of nodes) {
        const pulse = isCalmMotion ? 1 : 0.9 + Math.sin(ts * 0.0014 + n.phase) * 0.12;
        const radius = n.r * pulse;
        const rgb = n.warm ? palette.warmNode : palette.tealNode;

        // Soft halo
        const grad = ctx.createRadialGradient(n.x, n.y, 0, n.x, n.y, radius * 3.8);
        grad.addColorStop(0, `rgba(${rgb[0]}, ${rgb[1]}, ${rgb[2]}, ${palette.haloAlpha})`);
        grad.addColorStop(1, `rgba(${rgb[0]}, ${rgb[1]}, ${rgb[2]}, 0)`);
        ctx.fillStyle = grad;
        ctx.beginPath();
        ctx.arc(n.x, n.y, radius * 3.8, 0, Math.PI * 2);
        ctx.fill();

        // Core sphere
        ctx.fillStyle = `rgba(${rgb[0]}, ${rgb[1]}, ${rgb[2]}, ${palette.nodeAlpha})`;
        ctx.beginPath();
        ctx.arc(n.x, n.y, radius, 0, Math.PI * 2);
        ctx.fill();
      }
    };

    const resize = () => {
      const rect = canvas.getBoundingClientRect();
      width = Math.max(1, Math.floor(rect.width));
      height = Math.max(1, Math.floor(rect.height));
      const dpr = Math.min(window.devicePixelRatio || 1, 2);
      canvas.width = Math.floor(width * dpr);
      canvas.height = Math.floor(height * dpr);
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      syncPositions();
      if (isCalmMotion) {
        drawFrame(0);
      }
    };

    resize();

    const ro = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(resize) : null;
    ro?.observe(canvas);

    const io =
      typeof IntersectionObserver !== 'undefined'
        ? new IntersectionObserver((entries) => {
            visible = Boolean(entries[0]?.isIntersecting);
          })
        : null;
    io?.observe(canvas);

    const host = canvas.parentElement;
    const onMove = (e) => {
      const rect = canvas.getBoundingClientRect();
      pointerRef.current = {
        x: e.clientX - rect.left,
        y: e.clientY - rect.top,
        active: true,
      };
    };
    const onLeave = () => {
      pointerRef.current.active = false;
    };

    if (interactive && host && !isCalmMotion) {
      host.addEventListener('pointermove', onMove, { passive: true });
      host.addEventListener('pointerleave', onLeave, { passive: true });
    }

    if (!isCalmMotion) {
      const tick = (ts) => {
        if (visible && !document.hidden) {
          drawFrame(ts);
        }
        rafId = window.requestAnimationFrame(tick);
      };
      rafId = window.requestAnimationFrame(tick);
    }

    return () => {
      if (rafId !== null) window.cancelAnimationFrame(rafId);
      ro?.disconnect();
      io?.disconnect();
      if (interactive && host) {
        host.removeEventListener('pointermove', onMove);
        host.removeEventListener('pointerleave', onLeave);
      }
    };
  }, [density, interactive, isCalmMotion, resolvedTheme]);

  return (
    <canvas
      ref={canvasRef}
      aria-hidden="true"
      className={`pointer-events-none absolute inset-0 h-full w-full ${className}`.trim()}
    />
  );
}
