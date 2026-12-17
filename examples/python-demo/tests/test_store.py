from app.store import Store


def test_greet_in_french() -> None:
    assert Store().greet("Ada", "fr") == "Bonjour, Ada!"


def test_unknown_language_falls_back_to_english() -> None:
    assert Store().greet("Ada", "xx") == "Hello, Ada!"
