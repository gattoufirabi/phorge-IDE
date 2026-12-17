from app.store import Store


def main() -> None:
    store = Store()
    for lang in store.languages:
        print(store.greet("Phorge", lang))


if __name__ == "__main__":
    main()
