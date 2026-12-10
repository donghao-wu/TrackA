// Zero-dependency subtle acoustic cue synthesizer via Web Audio API.
// Respects DND / focus suppression; silently no-ops if audio hardware or autoplay is unavailable.

export type TrackaSoundKind = "completed" | "attention" | "error";

let sharedCtx: AudioContext | null = null;

function getAudioContext(): AudioContext | null {
  if (typeof window === "undefined") return null;
  const Ctor =
    window.AudioContext ||
    (window as unknown as { webkitAudioContext?: typeof AudioContext })
      .webkitAudioContext;
  if (!Ctor) return null;
  try {
    if (!sharedCtx) {
      sharedCtx = new Ctor();
    }
    if (sharedCtx.state === "suspended") {
      void sharedCtx.resume().catch(() => {});
    }
    return sharedCtx;
  } catch {
    return null;
  }
}

function scheduleTone(
  ctx: AudioContext,
  freqHz: number,
  startOffsetSec: number,
  durationSec: number,
  type: OscillatorType,
  peakGain: number,
  endFreqHz?: number,
): void {
  const now = ctx.currentTime + startOffsetSec;
  const osc = ctx.createOscillator();
  const gain = ctx.createGain();
  osc.type = type;
  osc.frequency.setValueAtTime(freqHz, now);
  if (endFreqHz !== undefined) {
    osc.frequency.exponentialRampToValueAtTime(endFreqHz, now + durationSec);
  }
  gain.gain.setValueAtTime(0.0001, now);
  gain.gain.exponentialRampToValueAtTime(peakGain, now + 0.014);
  gain.gain.exponentialRampToValueAtTime(0.0001, now + durationSec);
  osc.connect(gain);
  gain.connect(ctx.destination);
  osc.start(now);
  osc.stop(now + durationSec + 0.015);
}

export function playTrackaSound(kind: TrackaSoundKind): void {
  const ctx = getAudioContext();
  if (!ctx) return;
  try {
    if (kind === "completed") {
      // Crisp single glass chime (A5 -> E6)
      scheduleTone(ctx, 880, 0, 0.14, "sine", 0.045, 1318.5);
    } else if (kind === "attention") {
      // Soft two-tap precision tick (E5 -> A5)
      scheduleTone(ctx, 659.25, 0, 0.08, "triangle", 0.042);
      scheduleTone(ctx, 880, 0.095, 0.12, "triangle", 0.048);
    } else {
      // Low twin caution pulse (E4 -> B3)
      scheduleTone(ctx, 329.63, 0, 0.11, "triangle", 0.052, 261.63);
      scheduleTone(ctx, 261.63, 0.13, 0.14, "triangle", 0.048, 220);
    }
  } catch {
    // Never interrupt HUD flow on audio errors
  }
}
