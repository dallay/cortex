import assert from "node:assert/strict";
import test from "node:test";

import {rookFallback} from "../src/rook-fallback.ts";

test("the documented request matches the non-streaming Rook gateway fixture",
    () => {
      assert.deepEqual(rookFallback.request, {
        model: "rook/e2e",
        messages: [{role: "user", content: "hi"}],
        stream: false,
      });
    });

test(
    "the recorded trace preserves the attempted provider order and client result",
    () => {
      assert.deepEqual(
          rookFallback.steps.map(({label, result}) => [label, result]),
          [
            ["OpenAI adapter", "HTTP 500"],
            ["Anthropic adapter", "HTTP 200"],
            ["Client receives a reply", "HTTP 200"],
          ],
      );
      assert.equal(rookFallback.reply, "fallback reply");
    });
