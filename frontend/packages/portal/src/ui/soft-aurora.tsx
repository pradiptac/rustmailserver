"use client";

// `SoftAurora` of React Bits, see licences/. The shader is theirs, without the
// parts for the mouse and for clicks. What drives it is ours.
import { useEffect, useRef } from "react";

const VERTEX = `#version 300 es
const vec2 corners[3] = vec2[3](vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
void main() {
  gl_Position = vec4(corners[gl_VertexID], 0.0, 1.0);
}`;

const FRAGMENT = `#version 300 es
precision highp float;
uniform vec2 uResolution;
uniform float uFlow;
uniform float uHue;
uniform float uScale;
uniform float uBrightness;
uniform vec3 uColor1;
uniform vec3 uColor2;
uniform float uNoiseFreq;
uniform float uNoiseAmp;
uniform float uBandHeight;
uniform float uBandSpread;
uniform float uOctaveDecay;
uniform float uLayerOffset;
uniform float uSpectrum;
uniform float uLightMode;
uniform float uOpacity;
out vec4 fragColor;

#define TAU 6.28318

vec3 gradientHash(vec3 p) {
  p = vec3(
    dot(p, vec3(127.1, 311.7, 234.6)),
    dot(p, vec3(269.5, 183.3, 198.3)),
    dot(p, vec3(169.5, 283.3, 156.9))
  );
  vec3 h = fract(sin(p) * 43758.5453123);
  float phi = acos(2.0 * h.x - 1.0);
  float theta = TAU * h.y;
  return vec3(cos(theta) * sin(phi), sin(theta) * cos(phi), cos(phi));
}

float quinticSmooth(float t) {
  float t2 = t * t;
  float t3 = t * t2;
  return 6.0 * t3 * t2 - 15.0 * t2 * t2 + 10.0 * t3;
}

vec3 cosineGradient(float t, vec3 a, vec3 b, vec3 c, vec3 d) {
  return a + b * cos(TAU * (c * t + d));
}

float perlin3D(float amplitude, float frequency, float px, float py, float pz) {
  float x = px * frequency;
  float y = py * frequency;

  float fx = floor(x);
  float fy = floor(y);
  float fz = floor(pz);
  float cx = ceil(x);
  float cy = ceil(y);
  float cz = ceil(pz);

  vec3 g000 = gradientHash(vec3(fx, fy, fz));
  vec3 g100 = gradientHash(vec3(cx, fy, fz));
  vec3 g010 = gradientHash(vec3(fx, cy, fz));
  vec3 g110 = gradientHash(vec3(cx, cy, fz));
  vec3 g001 = gradientHash(vec3(fx, fy, cz));
  vec3 g101 = gradientHash(vec3(cx, fy, cz));
  vec3 g011 = gradientHash(vec3(fx, cy, cz));
  vec3 g111 = gradientHash(vec3(cx, cy, cz));

  float d000 = dot(g000, vec3(x - fx, y - fy, pz - fz));
  float d100 = dot(g100, vec3(x - cx, y - fy, pz - fz));
  float d010 = dot(g010, vec3(x - fx, y - cy, pz - fz));
  float d110 = dot(g110, vec3(x - cx, y - cy, pz - fz));
  float d001 = dot(g001, vec3(x - fx, y - fy, pz - cz));
  float d101 = dot(g101, vec3(x - cx, y - fy, pz - cz));
  float d011 = dot(g011, vec3(x - fx, y - cy, pz - cz));
  float d111 = dot(g111, vec3(x - cx, y - cy, pz - cz));

  float sx = quinticSmooth(x - fx);
  float sy = quinticSmooth(y - fy);
  float sz = quinticSmooth(pz - fz);

  float lx00 = mix(d000, d100, sx);
  float lx10 = mix(d010, d110, sx);
  float lx01 = mix(d001, d101, sx);
  float lx11 = mix(d011, d111, sx);

  float ly0 = mix(lx00, lx10, sy);
  float ly1 = mix(lx01, lx11, sy);

  return amplitude * mix(ly0, ly1, sz);
}

float auroraGlow(float t, vec2 uv) {
  float noiseVal = 0.0;
  float freq = uNoiseFreq;
  float amp = uNoiseAmp;
  vec2 samplePos = uv * uScale;

  for (float i = 0.0; i < 3.0; i += 1.0) {
    noiseVal += perlin3D(amp, freq, samplePos.x, samplePos.y, t);
    amp *= uOctaveDecay;
    freq *= 2.0;
  }

  float yBand = uv.y * 10.0 - uBandHeight * 10.0;
  return 0.3 * max(exp(uBandSpread * (1.0 - 1.1 * abs(noiseVal + yBand))), 0.0);
}

void main() {
  vec2 uv = gl_FragCoord.xy / uResolution.xy;
  vec2 field = gl_FragCoord.xy / uResolution.y;
  float t = 0.4 * uFlow;

  float glow1 = auroraGlow(t, field);
  float glow2 = auroraGlow(t + uLayerOffset, field);
  vec3 gradient1 = mix(vec3(1.0), cosineGradient(uv.x + uHue * 0.2, vec3(0.5), vec3(0.5), vec3(1.0), vec3(0.3, 0.20, 0.20)), uSpectrum);
  vec3 gradient2 = mix(vec3(1.0), cosineGradient(uv.x + uHue * 0.1, vec3(0.5), vec3(0.5), vec3(2.0, 1.0, 0.0), vec3(0.5, 0.20, 0.25)), uSpectrum);

  vec3 col = 0.99 * glow1 * gradient1 * uColor1;
  col += 0.99 * glow2 * gradient2 * uColor2;
  col *= uBrightness;

  float grain = (fract(52.9829189 * fract(dot(gl_FragCoord.xy, vec2(0.06711056, 0.00583715)))) - 0.5) / 255.0;
  if (uLightMode > 0.5) {
    float energy = max(col.r, max(col.g, col.b));
    vec3 hue = clamp(col / max(energy, 1e-4), 0.0, 1.0);
    vec3 average = (glow1 * uColor1 + glow2 * uColor2) / max(glow1 + glow2, 1e-4);
    float top = max(average.r, max(average.g, average.b));
    float spread = top - min(average.r, min(average.g, average.b));
    float core = smoothstep(0.55, 1.6, energy);
    float depth = 1.25 + 0.45 * core;
    vec3 tint = mix(average * 0.82, pow(average / max(top, 1e-4), vec3(depth + 0.6)), smoothstep(0.04, 0.2, spread));
    float vivid = smoothstep(0.12, 0.55, 1.0 - min(hue.r, min(hue.g, hue.b))) * smoothstep(0.04, 0.2, spread);
    vec3 ink = mix(tint, pow(hue, vec3(depth)), vivid) * mix(0.93, 0.8, core);
    float density = 0.88 * (1.0 - exp(-1.9 * pow(energy, 1.7)));
    density = clamp(density * uOpacity + grain, 0.0, 1.0);
    fragColor = vec4(ink * density, density);
  } else {
    float alpha = clamp(length(col), 0.0, 1.0);
    vec3 color = clamp(col, 0.0, 1.0);
    fragColor = vec4(clamp(color * alpha + grain, 0.0, alpha) * uOpacity, alpha * uOpacity);
  }
}`;

/** Fixed: one calm look. */
const LOOK = {
  uScale: 1.4, uNoiseFreq: 2.5, uNoiseAmp: 1, uBandHeight: 0.5, uBandSpread: 1, uOctaveDecay: 0.1, uLayerOffset: 0, uSpectrum: 0.15,
};
const SPEED = 0.35;
/** A slow light needs no more, and phones stay cool. */
const FRAME = 1000 / 30;
/** Then it has come to rest: what goes on moving disturbs some people, and WCAG 2.2.2 allows no more. */
const REST = 5000;

function prepare(gl: WebGL2RenderingContext) {
  const program = gl.createProgram();
  for (const [type, source] of [[gl.VERTEX_SHADER, VERTEX], [gl.FRAGMENT_SHADER, FRAGMENT]] as const) {
    const shader = gl.createShader(type);
    if (!shader) return null;
    gl.shaderSource(shader, source);
    gl.compileShader(shader);
    gl.attachShader(program, shader);
    gl.deleteShader(shader);
  }
  gl.linkProgram(program);
  return gl.getProgramParameter(program, gl.LINK_STATUS) ? program : null;
}

/** Any colour of the theme as three numbers from 0 to 1. */
function shown(color: string): [number, number, number] {
  const canvas = document.createElement("canvas");
  canvas.width = canvas.height = 1;
  const context = canvas.getContext("2d");
  if (!context) return [0.5, 0.5, 0.5];
  context.fillStyle = color;
  context.fillRect(0, 0, 1, 1);
  const [red = 0, green = 0, blue = 0] = context.getImageData(0, 0, 1, 1).data;
  return [red / 255, green / 255, blue / 255];
}

/**
 * A calm light in the colour of the brand. Decoration only: without WebGL there
 * is nothing, and for people who switched movement off one still picture.
 */
export function SoftAurora() {
  const place = useRef<HTMLCanvasElement>(null);
  useEffect(() => {
    const canvas = place.current;
    const gl = canvas?.getContext("webgl2", { alpha: true, antialias: false, depth: false, stencil: false, powerPreference: "low-power" });
    const program = gl && prepare(gl);
    if (!canvas || !gl || !program) return;
    const at = (name: string) => gl.getUniformLocation(program, name);
    const [size, flow, hue, color1, color2, bright, light, opacity] =
      ["uResolution", "uFlow", "uHue", "uColor1", "uColor2", "uBrightness", "uLightMode", "uOpacity"].map(at);
    gl.bindVertexArray(gl.createVertexArray());
    gl.useProgram(program);
    for (const [name, value] of Object.entries(LOOK)) gl.uniform1f(at(name) ?? null, value);

    const dark = window.matchMedia("(prefers-color-scheme: dark)");
    const still = window.matchMedia("(prefers-reduced-motion: reduce)");
    let waiting = 0;
    let last = 0;
    let time = 0;
    let spent = 0;
    const draw = (now: number) => {
      waiting = 0;
      if (now - last >= FRAME || still.matches) {
        const passed = last ? now - last : FRAME;
        spent = Math.min(spent + passed, REST);
        time += (Math.min(passed, 50) / 1000) * SPEED * (1 - spent / REST);
        last = now;
        gl.uniform1f(flow ?? null, time);
        gl.uniform1f(hue ?? null, time);
        gl.drawArrays(gl.TRIANGLES, 0, 3);
      }
      go();
    };
    const go = () => {
      if (!waiting && !still.matches && spent < REST && document.visibilityState === "visible") waiting = requestAnimationFrame(draw);
    };
    const begin = () => {
      const { width, height } = canvas.getBoundingClientRect();
      canvas.width = Math.max(1, Math.round(width / 2));
      canvas.height = Math.max(1, Math.round(height / 2));
      gl.viewport(0, 0, canvas.width, canvas.height);
      gl.uniform2f(size ?? null, canvas.width, canvas.height);
      const style = getComputedStyle(document.documentElement);
      gl.uniform3fv(color1 ?? null, shown(style.getPropertyValue("--brand")));
      gl.uniform3fv(color2 ?? null, shown(style.getPropertyValue("--brand-text")));
      gl.uniform1f(bright ?? null, dark.matches ? 0.9 : 1);
      gl.uniform1f(light ?? null, dark.matches ? 0 : 1);
      gl.uniform1f(opacity ?? null, dark.matches ? 0.7 : 0.5);
      if (!waiting) waiting = requestAnimationFrame(draw);
    };
    const resized = new ResizeObserver(begin);
    resized.observe(canvas);
    dark.addEventListener("change", begin);
    still.addEventListener("change", begin);
    document.addEventListener("visibilitychange", go);
    return () => {
      cancelAnimationFrame(waiting);
      resized.disconnect();
      dark.removeEventListener("change", begin);
      still.removeEventListener("change", begin);
      document.removeEventListener("visibilitychange", go);
      gl.deleteProgram(program);
    };
  }, []);
  return <canvas ref={place} className="absolute inset-0 size-full animate-in duration-1000 fade-in-0" aria-hidden />;
}
