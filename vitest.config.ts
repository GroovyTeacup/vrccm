import { defineConfig } from "vitest/config";

// Frontend unit tests run in Node; rendered journeys use the browser harness.
export default defineConfig({
  test: {
    include: ["src/**/*.test.ts"],
    environment: "node",
  },
});
