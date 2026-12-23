import next from "eslint-config-next/core-web-vitals";
import typescript from "eslint-config-next/typescript";

const config = [
  { ignores: [".next/**", "next-env.d.ts", "src/lib/api-types.ts"] },
  ...next,
  ...typescript,
  { settings: { react: { version: "19.3" } } },
];
export default config;
