# Runtime-oracle image: PHP CLI + xdebug (trace mode) + composer.
# Build arg PHP_VERSION selects the base (8.3 for laravel/framework, 8.5 for firefly-iii).
ARG PHP_VERSION=8.3
FROM php:${PHP_VERSION}-cli

# System deps needed by composer and by the corpora's ext requirements.
RUN apt-get update && apt-get install -y --no-install-recommends \
      git unzip libzip-dev libicu-dev libonig-dev libxml2-dev libpq-dev \
      libsqlite3-dev libgmp-dev libbz2-dev libcurl4-openssl-dev \
    && rm -rf /var/lib/apt/lists/*

# Core extensions the corpora declare in composer.json (ext-*).
RUN docker-php-ext-configure intl \
    && docker-php-ext-install -j"$(nproc)" \
       intl zip bcmath pdo_mysql pdo_pgsql pdo_sqlite gmp bz2 soap sockets \
    && (docker-php-ext-install -j"$(nproc)" mbstring 2>/dev/null || true)

# xdebug from pecl (latest supports 8.3-8.5). Do NOT enable globally here — we
# pass -d xdebug.mode=trace on the CLI so normal composer runs stay fast.
RUN pecl install xdebug \
    && docker-php-ext-enable xdebug \
    && printf "xdebug.mode=off\n" > /usr/local/etc/php/conf.d/zz-xdebug-default.ini

# composer
COPY --from=composer:2 /usr/bin/composer /usr/bin/composer

ENV COMPOSER_ALLOW_SUPERUSER=1
ENV COMPOSER_MEMORY_LIMIT=-1
WORKDIR /app
