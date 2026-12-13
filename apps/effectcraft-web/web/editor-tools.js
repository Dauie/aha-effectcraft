// The editor owns these operations. Only the browser can authorize an external client.
export async function registerEditorTools(context, request) {
  if (!context) return;
  const registrations = new AbortController();
  const expected = { type: 'string', minLength: 1, maxLength: 64 };
  const id = { type: 'integer', minimum: 0, maximum: Number.MAX_SAFE_INTEGER };
  const x = { type: 'integer', minimum: -2147483648, maximum: 2147483647 };

  async function register(name, description, properties, invoke, readOnly = false) {
    const required = Object.keys(properties);
    await context.registerTool({
      name, description, inputSchema: { type: 'object', properties, required, additionalProperties: false },
      annotations: { readOnlyHint: readOnly },
      async execute(args) {
        // The browser does not promise schema validation. Reject unknown fields before dispatch.
        if (!args || typeof args !== 'object' || Array.isArray(args) || Object.keys(args).length !== required.length ||
            !required.every(key => {
              if (!Object.hasOwn(args, key)) return false;
              const value = args[key], rule = properties[key];
              return rule.type === 'string' ? typeof value === 'string' && value.length >= rule.minLength && value.length <= rule.maxLength :
                Number.isSafeInteger(value) && value >= rule.minimum && value <= rule.maximum;
            })) throw new Error('Invalid editor tool input');
        try {
          const stamp = await invoke(args);
          // Only the engine's epoch:revision may leave this adapter, not arbitrary output.
          if (typeof stamp !== 'string' || !/^\d{1,20}:\d{1,20}$/.test(stamp)) throw new Error();
          return stamp;
        } catch {
          // Do not return project-derived diagnostics through WebMCP.
          throw new Error('Editor request did not complete. Inspect the project before another edit.');
        }
      },
    }, { signal: registrations.signal }); // No cross-origin exposure.
  }

  try {
    await register('effectcraft_project_stamp', 'Get the current project and revision stamp.', {},
      () => request('editor.projectStamp', {}), true);
    await register('effectcraft_move_final_key_x', 'Set the horizontal position of the final position key.', { expected, comp: id, layer: id, x },
      ({ expected, comp, layer, x }) => request('editor.applyScopedEdit', { expected, edit: { action: 'moveFinalKeyX', comp, layer, x } }));
    await register('effectcraft_shorten_one_frame', 'Shorten a composition by one complete frame.', { expected, comp: id },
      ({ expected, comp }) => request('editor.applyScopedEdit', { expected, edit: { action: 'shortenOneFrame', comp } }));
  } catch (error) {
    registrations.abort();
    throw error;
  }
}
