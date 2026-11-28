import { QueryClientProvider } from "@tanstack/react-query";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import App from "./App";
import { createHttpSparrowClient } from "./client/http";
import { createSparrowQueryClient } from "./client/query-client";
import "@fontsource-variable/saira/wdth.css";
import "./index.css";

const rootElement = requireApplicationRoot();
const client = createHttpSparrowClient();
const queryClient = createSparrowQueryClient();

createRoot(rootElement).render(
  <StrictMode>
    <QueryClientProvider client={queryClient}>
      <App client={client} />
    </QueryClientProvider>
  </StrictMode>,
);

function requireApplicationRoot(): HTMLElement {
  const element = document.getElementById("root");
  if (element === null) {
    throw new Error("Sparrow application root is missing");
  }
  return element;
}
