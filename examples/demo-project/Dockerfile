# PHP-FPM image for the demo project.
FROM php:8.3-fpm-alpine AS base
ARG APP_ENV=dev
ENV APP_ENV=${APP_ENV} \
    COMPOSER_ALLOW_SUPERUSER=1
WORKDIR /var/www/html
RUN docker-php-ext-install pdo_mysql \
    && echo "built for $APP_ENV"
COPY --chown=www-data:www-data . .
EXPOSE 9000
CMD ["php-fpm"]
