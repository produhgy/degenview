// Whole Rust stacks in a worker's panic report (the default keeps 10 frames).
Error.stackTraceLimit = 100;
// A thread's worker. It is a file of the site, not a blob, so relative URLs (fetch("/api/..."),
// XHR) resolve against the page's origin inside it. The page's wasm-bindgen glue arrives in the
// first message and is imported from there, with the module and the shared memory.
self.onmessage = async (event) => {
    self.onmessage = null;
    const { glue, module, memory, stack, kind, job } = event.data;
    const bindings = await import(glue);
    await bindings.default({ module_or_path: module, memory, thread_stack_size: stack });
    if (kind === "async") {
        try {
            await bindings.__degenview_web_std_async_entry(job);
        } finally {
            close();
        }
    } else {
        bindings.__degenview_web_std_pool_entry();
    }
};
