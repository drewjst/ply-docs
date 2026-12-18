import { fireEvent, render, screen } from "@testing-library/react"
import { describe, expect, it, vi } from "vitest"
import { Button } from "./button"

describe("Button", () => {
  // The registry component wraps a Base UI primitive. These cases fail if the
  // wrapper stops passing props through or stops applying its variant, which
  // is what a careless edit to a registry file breaks.
  it("renders a button that runs its click handler", () => {
    const onClick = vi.fn()
    render(<Button onClick={onClick}>Save</Button>)
    fireEvent.click(screen.getByRole("button", { name: "Save" }))
    expect(onClick).toHaveBeenCalledTimes(1)
  })

  it("doesn't run the handler when it is disabled", () => {
    const onClick = vi.fn()
    render(
      <Button disabled onClick={onClick}>
        Save
      </Button>
    )
    fireEvent.click(screen.getByRole("button", { name: "Save" }))
    expect(onClick).not.toHaveBeenCalled()
  })

  it("takes its colors from the tokens of its variant", () => {
    render(<Button variant="destructive">Delete</Button>)
    const button = screen.getByRole("button", { name: "Delete" })
    expect(button.className).toContain("text-destructive")
    expect(button.className).not.toContain("bg-primary")
  })
})
