from dataclasses import dataclass, field

DEFAULT_LANG = "en"


@dataclass
class Store:
    """Greetings by language. Try completion after `store.` and Ctrl+click."""

    greetings: dict[str, str] = field(default_factory=lambda: {"en": "Hello", "fr": "Bonjour"})

    def greet(self, name: str, lang: str = DEFAULT_LANG) -> str:
        word = self.greetings.get(lang, self.greetings[DEFAULT_LANG])
        return f"{word}, {name}!"

    @property
    def languages(self) -> list[str]:
        return sorted(self.greetings)
