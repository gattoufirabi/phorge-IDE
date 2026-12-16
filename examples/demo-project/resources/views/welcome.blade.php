{{-- Blade template: highlighted by Phorge's template lexer --}}
<!DOCTYPE html>
<html lang="en">
<head>
    <title>{{ $title ?? 'Welcome' }}</title>
</head>
<body class="antialiased">
    @if ($user)
        <h1>Hello, {{ $user->name }}!</h1>
    @else
        <a href="{{ route('login') }}">Log in</a>
    @endif

    @foreach ($items as $item)
        <li data-id="{{ $item->id }}">{!! $item->html !!}</li>
    @endforeach
</body>
</html>
