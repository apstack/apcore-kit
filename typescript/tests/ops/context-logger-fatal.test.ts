import { describe, expect, it, vi } from "vitest";
import { ContextLogger } from "../../src/ops/logging.js";

describe("ContextLogger sink levels", () => {
  it("forwards fatal messages to the configured LogSink", () => {
    const sink = vi.fn();
    const logger = new ContextLogger({ sink });
    logger.fatal("disk full", { device: "/dev/sda" });
    expect(sink).toHaveBeenCalledWith("fatal", "disk full", { device: "/dev/sda" });
  });

  it("still forwards info, warn, and error", () => {
    const sink = vi.fn();
    const logger = new ContextLogger({ sink });
    logger.info("i");
    logger.warn("w");
    logger.error("e");
    expect(sink.mock.calls.map((call) => call[0])).toEqual(["info", "warn", "error"]);
  });
});
