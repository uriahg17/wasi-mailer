const root = document.getElementById("api-docs");

fetch("/api/v1/openapi.json")
  .then((response) => {
    if (!response.ok) {
      throw new Error("schema request failed");
    }
    return response.json();
  })
  .then((schema) => {
    const list = document.createElement("ul");
    for (const [path, operations] of Object.entries(schema.paths ?? {})) {
      const item = document.createElement("li");
      const code = document.createElement("code");
      code.textContent = path;
      item.append(code, ` — ${Object.values(operations).map(({ summary }) => summary).join(", ")}`);
      list.append(item);
    }
    root.replaceChildren(list);
  })
  .catch(() => {
    root.textContent = "Unable to load API schema";
  });
