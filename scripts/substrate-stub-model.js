// The canned model replies of the stub upstream (scripts/substrate-kind.sh
// stub), for the KinD tests that let a real agent program finish a turn
// (PRD #2662): the first text below, or the second once the conversation holds
// the second task, in the shape each provider's API streams it. A
// request that is none of these is answered 404, and the stub logs them all.
const DONE = "KIND-TURN-DONE", SECOND = "KIND-SECOND-DONE";
const MODELS = ["gemini-3.1-pro-preview", "gemini-3-flash-preview", "gemini-2.5-pro", "gemini-2.5-flash"];

// How many turns of `body`'s conversation gave each task of a test: the
// messages that hold it, whoever they are from but the model. A request
// repeats the turns before it, so a task given again is there twice.
const given = (body) => {
  let asked = {};
  try { asked = JSON.parse(body); } catch {}
  const count = {};
  for (const turn of asked.messages || asked.contents || (Array.isArray(asked.input) ? asked.input : [])) {
    if (!turn.role || turn.role === "assistant" || turn.role === "model") continue;
    for (const task of new Set(JSON.stringify(turn).match(/KIND-TASK-[A-Z]+/g))) count[task] = (count[task] || 0) + 1;
  }
  return count;
};

const json = (r, status, value) => {
  r.writeHead(status, { "content-type": "application/json" });
  r.end(JSON.stringify(value));
};
// Server-sent events: with their type as the event's name, but for Gemini.
const events = (r, named, list) => {
  r.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache" });
  for (const e of list) r.write((named ? `event: ${e.type}\n` : "") + `data: ${JSON.stringify(e)}\n\n`);
  r.end();
};

function anthropic(r, asked, TEXT) {
  const usage = { input_tokens: 10, output_tokens: 5 };
  const message = { id: "msg_stub", type: "message", role: "assistant", model: asked.model || "stub",
    content: [], stop_reason: null, stop_sequence: null, usage };
  if (!asked.stream)
    return json(r, 200, { ...message, content: [{ type: "text", text: TEXT }], stop_reason: "end_turn" });
  events(r, true, [
    { type: "message_start", message },
    { type: "content_block_start", index: 0, content_block: { type: "text", text: "" } },
    { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: TEXT } },
    { type: "content_block_stop", index: 0 },
    { type: "message_delta", delta: { stop_reason: "end_turn", stop_sequence: null }, usage },
    { type: "message_stop" },
  ]);
}

function openai(r, asked, TEXT) {
  const part = { type: "output_text", text: TEXT, annotations: [] };
  const item = { id: "msg_stub", type: "message", role: "assistant", status: "completed", content: [part] };
  const usage = { input_tokens: 10, input_tokens_details: { cached_tokens: 0 }, output_tokens: 5,
    output_tokens_details: { reasoning_tokens: 0 }, total_tokens: 15 };
  const response = { id: "resp_stub", object: "response", created_at: 1700000000, model: asked.model || "stub",
    status: "in_progress", output: [] };
  const done = { ...response, status: "completed", output: [item], usage };
  if (!asked.stream) return json(r, 200, done);
  const at = { item_id: item.id, output_index: 0, content_index: 0 };
  const list = [
    { type: "response.created", response },
    { type: "response.output_item.added", output_index: 0, item: { ...item, status: "in_progress", content: [] } },
    { type: "response.content_part.added", ...at, part: { ...part, text: "" } },
    { type: "response.output_text.delta", ...at, delta: TEXT },
    { type: "response.output_text.done", ...at, text: TEXT },
    { type: "response.content_part.done", ...at, part },
    { type: "response.output_item.done", output_index: 0, item },
    { type: "response.completed", response: done },
  ];
  events(r, true, list.map((e, n) => ({ ...e, sequence_number: n })));
}

function gemini(r, path, stream, TEXT) {
  if (path.endsWith(":countTokens")) return json(r, 200, { totalTokens: 10 });
  const reply = {
    candidates: [{ index: 0, content: { role: "model", parts: [{ text: TEXT }] }, finishReason: "STOP" }],
    usageMetadata: { promptTokenCount: 10, candidatesTokenCount: 5, totalTokenCount: 15 },
    modelVersion: path.replace(/^.*\/models\/|:.*$/g, ""), responseId: "stub",
  };
  return stream ? events(r, false, [reply]) : json(r, 200, reply);
}

// Answer `q`, whose whole body is `body`.
module.exports = (q, body, r) => {
  const [path, query] = q.url.split("?");
  let asked = {};
  try { asked = JSON.parse(body); } catch {}
  const text = body.includes("KIND-TASK-TWO") ? SECOND : DONE;
  if (q.method === "POST") {
    if (path.endsWith("/messages/count_tokens")) return json(r, 200, { input_tokens: 10 });
    if (path.endsWith("/messages")) return anthropic(r, asked, text);
    if (path.endsWith("/responses")) return openai(r, asked, text);
    if (path.endsWith(":streamGenerateContent")) return gemini(r, path, (query || "").includes("alt=sse"), text);
    if (/:(generateContent|countTokens)$/.test(path)) return gemini(r, path, false, text);
  }
  // Codex asks for a WebSocket first and falls back to HTTP on this answer.
  if (q.headers.upgrade) return json(r, 426, { error: { message: "no WebSocket here" } });
  const model = (id) => ({ name: `models/${id}`, displayName: id, inputTokenLimit: 1000000, outputTokenLimit: 60000,
    supportedGenerationMethods: ["generateContent", "countTokens"] });
  const named = /\/v1beta\/models(?:\/([^/:]+))?$/.exec(path);
  if (q.method === "GET" && named) return json(r, 200, named[1] ? model(named[1]) : { models: MODELS.map(model) });
  if (q.method === "HEAD") return r.writeHead(200).end();
  return json(r, 404, { error: { type: "not_found_error", message: "dot-agent-deck stub: no such path" } });
};
module.exports.given = given;
