<?php

declare(strict_types=1);

namespace App\Model;

final class User
{
    public const ROLE_ADMIN = 'admin';

    public function __construct(
        private string $name,
        private string $email,
    ) {
    }

    public function greet(): string
    {
        return "Hello, {$this->name}!";
    }

    public function email(): string
    {
        return $this->email;
    }
}
