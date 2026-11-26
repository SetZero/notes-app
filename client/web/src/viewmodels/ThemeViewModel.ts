// Day or night: the user's choice, or the system's when there is none.

import { ViewModel } from "./ViewModel";

export type ThemeChoice = "system" | "day" | "night";

export interface ThemeState {
  choice: ThemeChoice;
  /** What is shown right now. */
  effective: "day" | "night";
}

export class ThemeViewModel extends ViewModel<ThemeState> {
  private static readonly KEY = "notes.theme";
  private readonly media = window.matchMedia("(prefers-color-scheme: dark)");

  public constructor() {
    const stored = window.localStorage.getItem(ThemeViewModel.KEY);
    const choice: ThemeChoice = stored === "day" || stored === "night" ? stored : "system";
    super({ choice, effective: "day" });
    this.apply(choice);
    this.media.addEventListener("change", () => this.apply(this.state.choice));
  }

  public choose(choice: ThemeChoice): void {
    if (choice === "system") window.localStorage.removeItem(ThemeViewModel.KEY);
    else window.localStorage.setItem(ThemeViewModel.KEY, choice);
    this.apply(choice);
  }

  /** Day to night and back, leaving the system's choice behind. */
  public toggle(): void {
    this.choose(this.state.effective === "day" ? "night" : "day");
  }

  private apply(choice: ThemeChoice): void {
    const effective = choice === "system" ? (this.media.matches ? "night" : "day") : choice;
    document.documentElement.dataset.theme = effective;
    this.setState({ choice, effective });
  }
}

/** One for the whole page: the welcome screen and the workspace share it. */
export const theme = new ThemeViewModel();
