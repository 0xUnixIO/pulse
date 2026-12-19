import { createRoot } from "react-dom/client"
import { RouterProvider } from "@tanstack/react-router"

import { ConfirmProvider } from "@/components/confirm"
import { ThemeProvider } from "@/components/theme"
import { Toaster } from "@/components/ui/sonner"
import { TooltipProvider } from "@/components/ui/tooltip"
import { router } from "./router"

const root = document.getElementById("root")
if (!root) throw new Error("Root element not found")

createRoot(root).render(
  <ThemeProvider>
    <TooltipProvider delay={300}>
      <ConfirmProvider>
        <RouterProvider router={router} />
      </ConfirmProvider>
      <Toaster position="top-center" richColors closeButton />
    </TooltipProvider>
  </ThemeProvider>
)
