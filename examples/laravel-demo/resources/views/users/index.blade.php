@extends('layouts.app')

@section('content')
    <h1>{{ $title }}</h1>
    @foreach ($users as $user)
        <p>{{ $user->name }}</p>
    @endforeach
@endsection
